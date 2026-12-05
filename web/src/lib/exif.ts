/** The EXIF capture time ("DateTimeOriginal") of a JPEG, as local time, or null
 *  if there is none (also for anything that isn't a JPEG, HEIC included). */
export function exifDateTimeOriginal(buf: ArrayBuffer): Date | null {
  try {
    return read(new DataView(buf))
  } catch {
    // truncated or damaged: no time
    return null
  }
}

const EXIF_IFD = 0x8769
const DATE_TIME_ORIGINAL = 0x9003

function read(v: DataView): Date | null {
  if (v.byteLength < 4 || v.getUint16(0) !== 0xffd8) return null
  let pos = 2
  while (pos + 4 <= v.byteLength) {
    if (v.getUint8(pos) !== 0xff) return null
    const marker = v.getUint8(pos + 1)
    if (marker === 0xff) {
      pos++ // fill byte
      continue
    }
    if (marker === 0xda || marker === 0xd9) return null // image data: no APP1 before it
    const len = v.getUint16(pos + 2)
    if (marker === 0xe1 && len >= 8 && v.getUint32(pos + 4) === 0x45786966 && v.getUint16(pos + 8) === 0) {
      return fromTiff(v, pos + 10, Math.min(pos + 2 + len, v.byteLength))
    }
    pos += 2 + len
  }
  return null
}

function fromTiff(v: DataView, tiff: number, end: number): Date | null {
  const order = v.getUint16(tiff)
  if (order !== 0x4949 && order !== 0x4d4d) return null
  const le = order === 0x4949
  if (v.getUint16(tiff + 2, le) !== 42) return null
  const u16 = (o: number) => v.getUint16(tiff + o, le)
  const u32 = (o: number) => v.getUint32(tiff + o, le)

  /** The value offset of `tag` in the IFD at `ifd`, with its type and count. */
  const find = (ifd: number, tag: number) => {
    if (tiff + ifd + 2 > end) return null
    const n = u16(ifd)
    for (let i = 0; i < n; i++) {
      const e = ifd + 2 + i * 12
      if (tiff + e + 12 > end) return null
      if (u16(e) === tag) return { entry: e, type: u16(e + 2), count: u32(e + 4) }
    }
    return null
  }

  const exif = find(u32(4), EXIF_IFD)
  if (!exif) return null
  const date = find(u32(exif.entry + 8), DATE_TIME_ORIGINAL)
  if (!date || date.type !== 2 || date.count < 19) return null
  // more than 4 bytes: the entry holds an offset
  const start = tiff + u32(date.entry + 8)
  if (start + 19 > end) return null
  let s = ''
  for (let i = 0; i < 19; i++) s += String.fromCharCode(v.getUint8(start + i))
  const m = /^(\d{4}):(\d{2}):(\d{2}) (\d{2}):(\d{2}):(\d{2})$/.exec(s)
  if (!m) return null
  const [y, mo, d, h, mi, se] = m.slice(1).map(Number)
  const out = new Date(y, mo - 1, d, h, mi, se)
  // new Date rolls 31 Feb over; a real capture time doesn't
  return out.getMonth() === mo - 1 && out.getDate() === d ? out : null
}
