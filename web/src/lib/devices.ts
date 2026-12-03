import { coalesce } from './coalesce'
import type { DeviceBody, DeviceView, FirmwareFile } from './devicesApi'
import { ApiError } from './settingsApi'

/** One firmware slot, the largest image the server takes. */
export const MAX_FIRMWARE_BYTES = 1_572_864

/** The beginning of the server's fixed text (GAVE_UP in src/device/manager.rs). */
const GAVE_UP = 'gave up waiting: '

/** The server's fixed text (WENT_BACK_LATER in src/device/manager.rs). */
const WENT_BACK_LATER = 'the update was confirmed, but the device later went back to its previous firmware'

/** The server's fixed text for it (DIFFERENT_DEVICE in src/device/manager.rs). */
const WRONG_DEVICE = 'a different device answers at this address'

export const isWrongDevice = (d: DeviceView): boolean => d.error === WRONG_DEVICE

/** An update has no result yet. A state this page doesn't know counts as one. */
export function isUnsettled(d: DeviceView): boolean {
  return d.pending_build !== null || !['idle', 'confirmed', 'rolled_back', 'failed'].includes(d.update_state)
}

const version = (v: string): string => (v.startsWith('v') ? v : `v${v}`)
const pad = (n: number): string => String(n).padStart(2, '0')
const sameDay = (a: Date, b: Date): boolean => a.toDateString() === b.toDateString()

/** The device's connection, in one line. */
export function deviceLine(d: DeviceView, nowMs: number): string {
  if (isWrongDevice(d)) return 'Different device at this address'
  if (d.online) return d.status ? `online · ${version(d.status.version)} · ${d.status.rssi} dBm` : 'online'
  if (d.last_seen_ms === null) return 'not seen yet'
  const t = new Date(d.last_seen_ms)
  const day = sameDay(t, new Date(nowMs)) ? '' : `${t.toLocaleDateString([], { day: 'numeric', month: 'short', year: 'numeric' })} `
  return `offline, last seen ${day}${pad(t.getHours())}:${pad(t.getMinutes())}`
}

/** How the current or last update is going; null if there is none. Only the
 *  server's settled states claim an outcome. */
export function updateText(d: DeviceView): string | null {
  switch (d.update_state) {
    case 'uploading':
      return 'Uploading…'
    case 'restarting':
      return 'Restarting…'
    case 'trial':
      return 'On trial: checking the new version (about 3 minutes)'
  }
  if (isUnsettled(d)) return 'Update in progress; no result yet'
  switch (d.update_state) {
    case 'confirmed':
      return 'Updated'
    case 'rolled_back':
      if (d.last_result === WENT_BACK_LATER) return `T${WENT_BACK_LATER.slice(1)}`
      return 'Update failed and was undone; the previous version is running'
    case 'failed':
      // Whether the update itself failed isn't known.
      if (d.last_result?.startsWith(GAVE_UP)) return `G${d.last_result.slice(1)}`
      return d.last_result ? `Update failed: ${d.last_result}` : 'Update failed'
  }
  return null
}

/** The focus is on a control the user can go on with, so a form that closes leaves
 *  it there. Otherwise it was in the form, or nowhere. */
export function focusIsElsewhere(at: Element | null, body: Element): boolean {
  return at !== null && at !== body && at.isConnected && !at.matches(':disabled')
}

export function canUpdate(d: DeviceView): boolean {
  return d.online && !isUnsettled(d) && !isWrongDevice(d)
}

/** How long until the next refresh. `waiting`: an update was started and no list
 *  has shown it yet. */
export function refreshMs(ds: DeviceView[], waiting = false): number {
  return waiting || ds.some(isUnsettled) ? 5000 : 30000
}

export const shortBuild = (buildId: string): string => buildId.slice(0, 7)

export const firmwareLabel = (f: FirmwareFile): string => `${version(f.version)} · build ${shortBuild(f.build_id)}`

export const isRunning = (d: DeviceView, f: FirmwareFile): boolean => d.status?.build_id === f.build_id

/** The stored firmware picked for a device, unless it has been deleted or is
 *  what the device now runs. */
export function pickedFirmware(d: DeviceView, firmware: FirmwareFile[], buildId: string | undefined): FirmwareFile | undefined {
  return firmware.find((f) => f.build_id === buildId && !isRunning(d, f))
}

export function uploadedText(ms: number, nowMs: number): string {
  const t = new Date(ms)
  if (sameDay(t, new Date(nowMs))) return 'uploaded today'
  return `uploaded ${t.toLocaleDateString([], { day: 'numeric', month: 'short', year: 'numeric' })}`
}

export function updateConfirmText(d: DeviceView, f: FirmwareFile): string {
  return `Update ${d.name} to ${firmwareLabel(f)}? The device restarts, and returns to its old version by itself if the new one fails.`
}

/** Why a file of this size can't be uploaded; null if it can. */
export function tooLargeText(size: number): string | null {
  return size > MAX_FIRMWARE_BYTES ? 'The file is too large: firmware can be at most 1,572,864 bytes.' : null
}

/** The request for the add or edit form. An edit with no token typed leaves it
 *  out, which keeps the stored one. */
export function deviceBody(f: { name: string; address: string; token: string }, edit: boolean, saveOffline: boolean): DeviceBody {
  const body: DeviceBody = { name: f.name, address: f.address.trim() }
  if (!edit || f.token !== '') body.token = f.token.trim()
  if (saveOffline) body.save_offline = true
  return body
}

/** Whether the server said that this device may be saved without reaching it. */
export function canSaveOffline(e: unknown): boolean {
  return e instanceof ApiError && e.status === 502 && (e.body as { can_save_offline?: unknown } | null)?.can_save_offline === true
}

/** Runs `job` at once, and again `nextMs()` after each run ends; runs never
 *  overlap. `now()` runs it at once (or right after the current run). After
 *  `stop()` no run starts. */
export function startRefresh(job: () => Promise<void>, nextMs: () => number): { now: () => Promise<void>; stop: () => void } {
  let stopped = false
  let timer: ReturnType<typeof setTimeout> | undefined
  const run = coalesce(async () => {
    clearTimeout(timer)
    if (stopped) return
    await job().catch(() => {})
    if (stopped) return
    timer = setTimeout(run, nextMs())
  })
  void run()
  return {
    now: run,
    stop() {
      stopped = true
      clearTimeout(timer)
    },
  }
}
