import { call } from './settingsApi'

/** A device's own report. The strings come from the device. */
export interface DeviceStatus {
  device_id: string
  version: string
  build_id: string
  git: string
  slot: string
  state: string
  trial_remaining_s: number
  dry_run_ok: boolean
  update: { build_id: string; result: string }
  uptime_s: number
  reset_reason: string
  rssi: number
  heap_free: number
  /** Absent (null) from old firmware, which is a classic ESP32. "" if the device
   *  sent something that isn't a chip name. Never test it for truthiness. */
  chip?: string | null
  /** Absent, null or 0 if unknown. */
  flash_bytes?: number | null
  log_bytes?: number | null
}

export interface DeviceView {
  id: number
  name: string
  address: string
  device_id: string | null
  online: boolean
  last_seen_ms: number | null
  error: string | null
  /** The last status seen, kept while the device is offline. */
  status: DeviceStatus | null
  update_state: string
  pending_build: string | null
  last_result: string | null
}

export interface FirmwareFile {
  build_id: string
  version: string
  size: number
  uploaded_ms: number
  chip: 'esp32' | 'esp32s3'
}

export interface DeviceBody {
  name: string
  address: string
  /** Left out of an edit, the server keeps the one it has. */
  token?: string
  save_offline?: boolean
}

/** A refresh that takes longer is given up, so that the next one can start. */
const READ_TIMEOUT_MS = 15_000

const get = <T>(url: string) => call<T | null>('GET', url, undefined, AbortSignal.timeout(READ_TIMEOUT_MS))

function array<T>(v: unknown): T[] {
  if (!Array.isArray(v)) throw new Error('unexpected reply from the server')
  return v as T[]
}

/** Calls for the Devices section; all are Admin only. */
export const devicesApi = {
  list: async () => array<DeviceView>((await get<{ devices?: unknown }>('/api/devices'))?.devices),
  add: (body: DeviceBody) => call<{ id: number }>('POST', '/api/devices', body),
  edit: (id: number, body: DeviceBody) => call<{ ok: true }>('PUT', `/api/devices/${id}`, body),
  remove: (id: number) => call<{ ok: true }>('DELETE', `/api/devices/${id}`),
  update: (id: number, buildId: string) => call<{ ok: true }>('POST', `/api/devices/${id}/update`, { build_id: buildId }),
  firmware: async () => array<FirmwareFile>((await get<{ firmware?: unknown }>('/api/firmware'))?.firmware),
  upload: (file: Blob) => call<FirmwareFile>('POST', '/api/firmware', file),
  removeFirmware: (buildId: string) => call<{ ok: true }>('DELETE', `/api/firmware/${buildId}`),
}
