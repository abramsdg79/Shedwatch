import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { devicesApi, type DeviceStatus, type DeviceView, type FirmwareFile } from './devicesApi'
import {
  canSaveOffline,
  canUpdate,
  chipLabel,
  deviceBody,
  deviceLine,
  firmwareLabel,
  fits,
  focusIsElsewhere,
  hardwareText,
  isRunning,
  isUnsettled,
  isWrongDevice,
  pickedFirmware,
  MAX_FIRMWARE_BYTES,
  refreshMs,
  shortBuild,
  startRefresh,
  tooLargeText,
  updateConfirmText,
  updateText,
  uploadedText,
} from './devices'
import { ApiError, settingsApi } from './settingsApi'

const BUILD = '3f9a2c1' + 'b'.repeat(57)
const WRONG = 'a different device answers at this address'

const status = (over: Partial<DeviceStatus> = {}): DeviceStatus => ({
  device_id: '02005e10a1c4',
  version: '0.1.0',
  build_id: 'a'.repeat(64),
  git: 'abc1234',
  slot: 'ota_0',
  state: 'confirmed',
  trial_remaining_s: 0,
  dry_run_ok: false,
  update: { build_id: '', result: 'none' },
  uptime_s: 1,
  reset_reason: 'poweron',
  rssi: -61,
  heap_free: 100000,
  ...over,
})

const device = (over: Partial<DeviceView> = {}): DeviceView => ({
  id: 1,
  name: 'Garage',
  address: '192.0.2.50',
  device_id: '02005e10a1c4',
  online: true,
  last_seen_ms: new Date(2026, 11, 2, 14, 2).getTime(),
  error: null,
  status: status(),
  update_state: 'idle',
  pending_build: null,
  last_result: null,
  ...over,
})
const offline = (over: Partial<DeviceView> = {}) => device({ online: false, error: 'unreachable', ...over })
const pending = (update_state: string) => device({ update_state, pending_build: BUILD })
const now = new Date(2026, 11, 2, 18, 0).getTime()

describe('deviceLine', () => {
  it('shows version and signal when online', () => expect(deviceLine(device(), now)).toBe('online · v0.1.0 · -61 dBm'))
  it('does not double a leading v', () =>
    expect(deviceLine(device({ status: status({ version: 'v0.1.0' }) }), now)).toBe('online · v0.1.0 · -61 dBm'))
  it('shows only online without a status', () => expect(deviceLine(device({ status: null }), now)).toBe('online'))
  it('shows when it was last seen', () => expect(deviceLine(offline(), now)).toBe('offline, last seen 14:02'))
  it('writes midnight as 00', () =>
    expect(deviceLine(offline({ last_seen_ms: new Date(2026, 11, 2, 0, 5).getTime() }), now)).toBe('offline, last seen 00:05'))
  it('adds the date on another day', () => {
    const text = deviceLine(offline({ last_seen_ms: new Date(2026, 10, 28, 14, 2).getTime() }), now)
    expect(text).toMatch(/^offline, last seen .*28.* 14:02$/)
  })
  it('says when it was never seen', () =>
    expect(deviceLine(offline({ last_seen_ms: null, status: null }), now)).toBe('not seen yet'))
  it('says when a different device answers, seen or not', () => {
    expect(deviceLine(offline({ error: WRONG }), now)).toBe('Different device at this address')
    expect(deviceLine(offline({ error: WRONG, last_seen_ms: null }), now)).toBe('Different device at this address')
  })
  it('does not call other errors a different device', () => {
    expect(isWrongDevice(offline({ error: 'the device did not accept the token' }))).toBe(false)
    expect(isWrongDevice(device())).toBe(false)
  })
})

describe('updateText', () => {
  it('is null when idle', () => expect(updateText(device())).toBeNull())
  it.each([
    ['uploading', 'Uploading…'],
    ['restarting', 'Restarting…'],
    ['trial', 'On trial: checking the new version (about 3 minutes)'],
  ])('%s', (state, text) => expect(updateText(pending(state))).toBe(text))
  it.each([
    ['confirmed', 'update confirmed', 'Updated'],
    ['rolled_back', 'x', 'Update failed and was undone; the previous version is running'],
    [
      'rolled_back',
      'the update was confirmed, but the device later went back to its previous firmware',
      'The update was confirmed, but the device later went back to its previous firmware',
    ],
    ['failed', 'refused: the device is busy', 'Update failed: refused: the device is busy'],
    [
      'failed',
      "gave up waiting: the device could not be reached, so the result is unknown",
      "Gave up waiting: the device could not be reached, so the result is unknown",
    ],
  ])('%s', (update_state, last_result, text) => expect(updateText(device({ update_state, last_result }))).toBe(text))
  it('failed without a reason', () => expect(updateText(device({ update_state: 'failed' }))).toBe('Update failed'))
  it.each(['idle', 'confirmed', 'rolled_back', 'failed', 'later_state', ''])('%s while pending claims nothing', (state) => {
    expect(updateText(pending(state))).toBe('Update in progress; no result yet')
  })
  it('an unknown state without a pending build claims nothing', () =>
    expect(updateText(device({ update_state: 'later_state', last_result: 'ok' }))).toBe('Update in progress; no result yet'))
  it.each(['constructor', '__proto__', 'toString'])('%s is just another unknown state', (state) =>
    expect(updateText(device({ update_state: state }))).toBe('Update in progress; no result yet'))
  it.each(['uploading', 'restarting', 'trial'])('a stuck %s claims neither success nor failure', (state) => {
    const text = updateText(offline({ update_state: state, pending_build: BUILD }))
    expect(text).not.toMatch(/fail|updated|undone/i)
  })
})

describe('focusIsElsewhere', () => {
  const el = (isConnected: boolean, disabled = false) =>
    ({ isConnected, matches: (s: string) => s === ':disabled' && disabled }) as unknown as Element
  const body = el(true)
  // Whether inside the Devices section or not: the form itself is gone by then.
  it('is true on a control on the page', () => expect(focusIsElsewhere(el(true), body)).toBe(true))
  it('is false when nothing has the focus', () => {
    expect(focusIsElsewhere(null, body)).toBe(false)
    expect(focusIsElsewhere(body, body)).toBe(false)
  })
  it('is false on a control that was removed or disabled', () => {
    expect(focusIsElsewhere(el(false), body)).toBe(false)
    expect(focusIsElsewhere(el(true, true), body)).toBe(false)
  })
})

describe('isUnsettled', () => {
  it.each(['idle', 'confirmed', 'rolled_back', 'failed'])('%s is settled', (s) => expect(isUnsettled(device({ update_state: s }))).toBe(false))
  it.each(['uploading', 'restarting', 'trial', 'later_state'])('%s is not', (s) => expect(isUnsettled(device({ update_state: s }))).toBe(true))
  it.each(['idle', 'confirmed', 'failed'])('%s with a pending build is not', (s) => expect(isUnsettled(pending(s))).toBe(true))
})

describe('canUpdate', () => {
  it('is true online and settled', () => {
    for (const s of ['idle', 'confirmed', 'rolled_back', 'failed']) expect(canUpdate(device({ update_state: s }))).toBe(true)
  })
  it('is false offline', () => expect(canUpdate(offline())).toBe(false))
  it('is false unsettled', () => {
    expect(canUpdate(pending('trial'))).toBe(false)
    expect(canUpdate(device({ pending_build: BUILD }))).toBe(false)
  })
  it('is false for a wrong device', () => expect(canUpdate(device({ error: WRONG }))).toBe(false))
  it('is false before the device has answered', () => expect(canUpdate(device({ status: null }))).toBe(false))
})

describe('refreshMs', () => {
  it('is 30 s when settled', () => {
    expect(refreshMs([])).toBe(30000)
    expect(refreshMs([device(), offline()])).toBe(30000)
  })
  it('is 5 s while any is unsettled', () => expect(refreshMs([device(), pending('uploading')])).toBe(5000))
})

describe('refreshMs while an update was just started', () => {
  it('is 5 s though no list shows it', () => expect(refreshMs([device()], true)).toBe(5000))
})

describe('pickedFirmware', () => {
  const fws = [BUILD, 'c'.repeat(64)].map((build_id) => ({ build_id, version: '0.1.1', size: 1, uploaded_ms: 1, chip: 'esp32' as const }))
  it('finds the picked build', () => expect(pickedFirmware(device(), fws, fws[1].build_id)).toBe(fws[1]))
  it('is nothing unpicked or deleted', () => {
    expect(pickedFirmware(device(), fws, undefined)).toBeUndefined()
    expect(pickedFirmware(device(), fws, '')).toBeUndefined()
    expect(pickedFirmware(device(), [], BUILD)).toBeUndefined()
  })
  it('is not what the device now runs', () => {
    const d = device({ status: status({ build_id: BUILD }) })
    expect(isRunning(d, fws[0])).toBe(true)
    expect(isRunning(d, fws[1])).toBe(false)
    expect(isRunning(device({ status: null }), fws[0])).toBe(false)
    expect(pickedFirmware(d, fws, BUILD)).toBeUndefined()
    expect(pickedFirmware(d, fws, fws[1].build_id)).toBe(fws[1])
  })
})

describe('firmware texts', () => {
  const fw: FirmwareFile = { build_id: BUILD, version: '0.1.1', size: 1000, uploaded_ms: now, chip: 'esp32' }
  it('shortens the build to 7', () => expect(shortBuild(BUILD)).toBe('3f9a2c1'))
  it('tells builds of one version apart', () => {
    expect(firmwareLabel(fw)).toBe('ESP32 · v0.1.1 · build 3f9a2c1')
    expect(firmwareLabel({ ...fw, chip: 'esp32s3', version: '0.2.0' })).toBe('ESP32-S3 · v0.2.0 · build 3f9a2c1')
    expect(firmwareLabel({ ...fw, build_id: 'c'.repeat(64) })).not.toBe(firmwareLabel(fw))
  })
  it('names the device, version and build to confirm', () =>
    expect(updateConfirmText(device(), fw)).toBe(
      'Update Garage to ESP32 · v0.1.1 · build 3f9a2c1? The device restarts, and returns to its old version by itself if the new one fails.',
    ))
  it('says when it was uploaded', () => {
    expect(uploadedText(now - 3600_000, now)).toBe('uploaded today')
    expect(uploadedText(new Date(2026, 10, 2, 18, 0).getTime(), now)).toMatch(/^uploaded .*2026/)
    expect(uploadedText(new Date(2025, 11, 2, 18, 0).getTime(), now)).toMatch(/^uploaded .*2025/)
  })
  it('refuses only files over one slot', () => {
    expect(MAX_FIRMWARE_BYTES).toBe(1_572_864)
    expect(tooLargeText(1_572_864)).toBeNull()
    expect(tooLargeText(1_572_865)).toBe('The file is too large: firmware can be at most 1,572,864 bytes.')
  })
})

describe('deviceBody', () => {
  const form = { name: 'Garage', address: ' 192.0.2.50 ', token: ' sw1_x ' }
  it('trims the address and token', () =>
    expect(deviceBody(form, false, false)).toEqual({ name: 'Garage', address: '192.0.2.50', token: 'sw1_x' }))
  it('an edit without a token leaves it out', () =>
    expect('token' in deviceBody({ ...form, token: '' }, true, false)).toBe(false))
  it('an edit with a token sends it', () => expect(deviceBody(form, true, false).token).toBe('sw1_x'))
  it('a blank but typed token is sent for the server to refuse', () =>
    expect(deviceBody({ ...form, token: '  ' }, true, false).token).toBe(''))
  it('an add always sends the token', () => expect(deviceBody({ ...form, token: '' }, false, false).token).toBe(''))
  it('asks to save offline only when told to', () => {
    expect('save_offline' in deviceBody(form, false, false)).toBe(false)
    expect(deviceBody(form, true, true).save_offline).toBe(true)
  })
})

describe('canSaveOffline', () => {
  const msg = 'the device could not be reached'
  it('only a 502 that says so', () => expect(canSaveOffline(new ApiError(msg, 502, { error: msg, can_save_offline: true }))).toBe(true))
  it.each([
    ['the same text without it', new ApiError(msg, 502, { error: msg })],
    ['false', new ApiError(msg, 502, { can_save_offline: false })],
    ['not a boolean', new ApiError(msg, 502, { can_save_offline: 'true' })],
    ['another status', new ApiError(msg, 409, { can_save_offline: true })],
    ['no body', new ApiError('HTTP 502', 502, null)],
    ['a text body', new ApiError('HTTP 502', 502, 'can_save_offline')],
    ['a plain error', new Error(msg)],
    ['not an error', { status: 502, body: { can_save_offline: true } }],
  ])('not %s', (_, e) => expect(canSaveOffline(e)).toBe(false))
})

describe('devicesApi', () => {
  afterEach(() => vi.unstubAllGlobals())
  function stubFetch(status: number, body: unknown) {
    const f = vi.fn(async () => new Response(JSON.stringify(body), { status }))
    vi.stubGlobal('fetch', f)
    return f
  }
  const sent = (f: ReturnType<typeof stubFetch>) => {
    expect(f).toHaveBeenCalledTimes(1)
    const [url, init] = f.mock.calls[0] as unknown as [string, RequestInit]
    return { url, init, headers: new Headers(init.headers) }
  }
  const body = { name: 'Garage', address: '192.0.2.50', token: 'sw1_x' }

  it('lists devices and firmware', async () => {
    let f = stubFetch(200, { devices: [device()] })
    expect(await devicesApi.list()).toEqual([device()])
    expect(sent(f)).toMatchObject({ url: '/api/devices', init: { method: 'GET', credentials: 'same-origin' } })
    f = stubFetch(200, { firmware: [] })
    expect(await devicesApi.firmware()).toEqual([])
    expect(sent(f)).toMatchObject({ url: '/api/firmware', init: { method: 'GET' } })
  })
  it('gives up its two reads after 15 s, and nothing else', async () => {
    const signal = new AbortController().signal
    const timeout = vi.spyOn(AbortSignal, 'timeout').mockReturnValue(signal)
    try {
      let f = stubFetch(200, { devices: [] })
      await devicesApi.list()
      expect(sent(f).init.signal).toBe(signal)
      f = stubFetch(200, { firmware: [] })
      await devicesApi.firmware()
      expect(sent(f).init.signal).toBe(signal)
      expect(timeout.mock.calls).toEqual([[15_000], [15_000]])
      for (const run of [() => devicesApi.add(body), () => devicesApi.update(7, BUILD), () => devicesApi.upload(new Blob()), () => settingsApi.status()]) {
        f = stubFetch(200, {})
        await run()
        expect(sent(f).init.signal).toBeUndefined()
      }
      expect(timeout).toHaveBeenCalledTimes(2)
    } finally {
      timeout.mockRestore()
    }
  })
  it('refuses a list reply without a list', async () => {
    stubFetch(200, {})
    await expect(devicesApi.list()).rejects.toThrow('unexpected reply from the server')
    stubFetch(200, null)
    await expect(devicesApi.firmware()).rejects.toThrow('unexpected reply from the server')
  })
  it.each([
    ['add', () => devicesApi.add(body), 'POST', '/api/devices', body],
    ['edit', () => devicesApi.edit(7, body), 'PUT', '/api/devices/7', body],
    ['remove', () => devicesApi.remove(7), 'DELETE', '/api/devices/7', {}],
    ['update', () => devicesApi.update(7, BUILD), 'POST', '/api/devices/7/update', { build_id: BUILD }],
    ['removeFirmware', () => devicesApi.removeFirmware(BUILD), 'DELETE', `/api/firmware/${BUILD}`, {}],
  ])('%s', async (_, run, method, url, json) => {
    const f = stubFetch(200, { ok: true })
    await run()
    const s = sent(f)
    expect(s.url).toBe(url)
    expect(s.init.method).toBe(method)
    expect(s.init.credentials).toBe('same-origin')
    expect(s.headers.get('X-Shedwatch')).toBe('1')
    expect(s.headers.get('Content-Type')).toBe('application/json')
    expect(JSON.parse(s.init.body as string)).toEqual(json)
  })
  it('uploads the file itself as octet-stream', async () => {
    const f = stubFetch(201, { build_id: BUILD })
    const file = new Blob([new Uint8Array([0xe9, 0, 255])], { type: 'application/x-other' })
    await devicesApi.upload(file)
    const s = sent(f)
    expect(s.url).toBe('/api/firmware')
    expect(s.init.method).toBe('POST')
    expect(s.init.credentials).toBe('same-origin')
    expect(s.headers.get('X-Shedwatch')).toBe('1')
    expect(s.headers.get('Content-Type')).toBe('application/octet-stream')
    expect(s.init.body).toBe(file)
  })
  it('an error carries the text, status and body', async () => {
    const reply = { error: 'the device could not be reached', can_save_offline: true }
    stubFetch(502, reply)
    for (const run of [() => devicesApi.add(body), () => devicesApi.edit(7, body)]) {
      const e = await run().catch((x: unknown) => x)
      expect(e).toBeInstanceOf(ApiError)
      expect(e).toMatchObject({ message: reply.error, status: 502, body: reply })
      expect(canSaveOffline(e)).toBe(true)
    }
  })
  it('an error without JSON still says its status', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('nope', { status: 405 })))
    await expect(settingsApi.logoutUsers()).rejects.toMatchObject({ message: 'HTTP 405', status: 405, body: null })
  })
})

describe('startRefresh', () => {
  beforeEach(() => void vi.useFakeTimers())
  afterEach(() => void vi.useRealTimers())
  /** A job whose runs are answered by hand. */
  function setup(ms = 30000) {
    const runs: (() => void)[] = []
    const job = vi.fn(() => new Promise<void>((r) => runs.push(r)))
    let every = ms
    const r = startRefresh(job, () => every)
    const answer = async (i: number) => {
      runs[i]()
      await vi.advanceTimersByTimeAsync(0)
    }
    return { job, r, answer, setMs: (v: number) => (every = v) }
  }
  it('starts at once and repeats after each reply', async () => {
    const t = setup()
    expect(t.job).toHaveBeenCalledTimes(1)
    await t.answer(0)
    await vi.advanceTimersByTimeAsync(29_999)
    expect(t.job).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(t.job).toHaveBeenCalledTimes(2)
  })
  it('never overlaps', async () => {
    const t = setup()
    await vi.advanceTimersByTimeAsync(300_000)
    expect(t.job).toHaveBeenCalledTimes(1)
  })
  it('uses the interval as it is after the reply', async () => {
    const t = setup()
    t.setMs(5000)
    await t.answer(0)
    await vi.advanceTimersByTimeAsync(5000)
    expect(t.job).toHaveBeenCalledTimes(2)
  })
  it('now() runs at once and replaces the timer', async () => {
    const t = setup()
    await t.answer(0)
    await vi.advanceTimersByTimeAsync(20_000)
    void t.r.now()
    expect(t.job).toHaveBeenCalledTimes(2)
    await t.answer(1)
    await vi.advanceTimersByTimeAsync(29_999)
    expect(t.job).toHaveBeenCalledTimes(2)
    await vi.advanceTimersByTimeAsync(1)
    expect(t.job).toHaveBeenCalledTimes(3)
  })
  it('now() during a run adds one run after it', async () => {
    const t = setup()
    void t.r.now()
    void t.r.now()
    expect(t.job).toHaveBeenCalledTimes(1)
    await t.answer(0)
    expect(t.job).toHaveBeenCalledTimes(2)
    await t.answer(1)
    await vi.advanceTimersByTimeAsync(29_999)
    expect(t.job).toHaveBeenCalledTimes(2)
  })
  it('goes on after a run that throws', async () => {
    const job = vi.fn(async () => {
      throw new Error('x')
    })
    const r = startRefresh(job, () => 30000)
    await vi.advanceTimersByTimeAsync(30_000)
    expect(job).toHaveBeenCalledTimes(2)
    r.stop()
  })
  it('stops between runs', async () => {
    const t = setup()
    await t.answer(0)
    t.r.stop()
    expect(vi.getTimerCount()).toBe(0)
    void t.r.now()
    await vi.advanceTimersByTimeAsync(300_000)
    expect(t.job).toHaveBeenCalledTimes(1)
  })
  it('leaves no timer when stopped during a run', async () => {
    const t = setup()
    t.r.stop()
    await t.answer(0)
    expect(vi.getTimerCount()).toBe(0)
  })
  it('stops during a run, with another one asked for', async () => {
    const t = setup()
    void t.r.now()
    t.r.stop()
    await t.answer(0)
    expect(vi.getTimerCount()).toBe(0)
    await vi.advanceTimersByTimeAsync(300_000)
    expect(t.job).toHaveBeenCalledTimes(1)
  })
})

describe('chip and storage', () => {
  const s3 = (over: Partial<DeviceStatus> = {}) =>
    device({ status: status({ chip: 'esp32s3', flash_bytes: 16 * 1048576, log_bytes: 13_500_000, ...over }) })
  const fw = (chip: 'esp32' | 'esp32s3'): FirmwareFile => ({ build_id: BUILD, version: '0.2.0', size: 1, uploaded_ms: 1, chip })

  it('names the chips', () => {
    expect(chipLabel('esp32')).toBe('ESP32')
    expect(chipLabel('esp32s3')).toBe('ESP32-S3')
    expect(chipLabel(undefined)).toBe('ESP32')
    expect(chipLabel('')).toBe('')
    expect(chipLabel('esp32c6')).toBe('esp32c6')
  })
  it('shows chip, flash and log space', () => expect(hardwareText(s3())).toBe('ESP32-S3 · 16 MB · log 12.9 MB'))
  it('shows a whole size without a decimal and a part with one', () => {
    expect(hardwareText(s3({ flash_bytes: 8 * 1048576, log_bytes: 2 * 1048576 }))).toBe('ESP32-S3 · 8 MB · log 2 MB')
    expect(hardwareText(s3({ flash_bytes: 4_718_592 }))).toBe('ESP32-S3 · 4.5 MB · log 12.9 MB')
  })
  it('is only the chip without sizes', () => {
    expect(hardwareText(device())).toBe('ESP32')
    expect(hardwareText(s3({ flash_bytes: 0, log_bytes: 0 }))).toBe('ESP32-S3')
    expect(hardwareText(s3({ flash_bytes: null, log_bytes: undefined }))).toBe('ESP32-S3')
  })
  it('leaves out a size that is unknown', () => expect(hardwareText(s3({ log_bytes: 0 }))).toBe('ESP32-S3 · 16 MB'))
  it('is nothing without a status', () => expect(hardwareText(device({ status: null }))).toBeNull())
  it('shows an unknown chip by its own name', () => expect(hardwareText(s3({ chip: 'esp32c6' }))).toBe('esp32c6 · 16 MB · log 12.9 MB'))
  it('shows no chip name for an invalid chip', () => {
    expect(hardwareText(s3({ chip: '' }))).toBe('16 MB · log 12.9 MB')
    expect(hardwareText(s3({ chip: '', flash_bytes: 0, log_bytes: 0 }))).toBeNull()
  })

  it('fits the image of its own chip only', () => {
    expect(fits(s3(), fw('esp32s3'))).toBe(true)
    expect(fits(s3(), fw('esp32'))).toBe(false)
    expect(fits(s3({ chip: 'esp32' }), fw('esp32'))).toBe(true)
  })
  it('treats a missing chip as the classic ESP32', () => {
    expect(fits(device(), fw('esp32'))).toBe(true)
    expect(fits(device(), fw('esp32s3'))).toBe(false)
    expect(fits(s3({ chip: null }), fw('esp32'))).toBe(true)
  })
  it('fits nothing for an unknown or invalid chip, or no status', () => {
    for (const chip of ['esp32c6', '']) for (const c of ['esp32', 'esp32s3'] as const) expect(fits(s3({ chip }), fw(c))).toBe(false)
    expect(fits(device({ status: null }), fw('esp32'))).toBe(false)
  })
  it('does not pick a build that does not fit', () => {
    expect(pickedFirmware(s3(), [fw('esp32')], BUILD)).toBeUndefined()
    expect(pickedFirmware(s3(), [fw('esp32s3')], BUILD)).toBeDefined()
  })
})
