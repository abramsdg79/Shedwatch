import { describe, expect, it } from 'vitest'
import { exifDateTimeOriginal } from './exif'

/** SOI + APP1("Exif") with IFD0 -> ExifIFD -> 0x9003, in either byte order. */
function jpeg(le: boolean, stamp = '2026:12:05 17:02:11'): ArrayBuffer {
  const tiff = new DataView(new ArrayBuffer(8 + 2 + 12 + 4 + 2 + 12 + 4 + 20))
  tiff.setUint16(0, le ? 0x4949 : 0x4d4d)
  tiff.setUint16(2, 42, le)
  tiff.setUint32(4, 8, le)
  // IFD0 at 8: one entry, the ExifIFD pointer, to 26
  tiff.setUint16(8, 1, le)
  tiff.setUint16(10, 0x8769, le)
  tiff.setUint16(12, 4, le)
  tiff.setUint32(14, 1, le)
  tiff.setUint32(18, 26, le)
  tiff.setUint32(22, 0, le)
  // ExifIFD at 26: one entry, DateTimeOriginal, ascii x20 at 44
  tiff.setUint16(26, 1, le)
  tiff.setUint16(28, 0x9003, le)
  tiff.setUint16(30, 2, le)
  tiff.setUint32(32, 20, le)
  tiff.setUint32(36, 44, le)
  tiff.setUint32(40, 0, le)
  for (let i = 0; i < stamp.length; i++) tiff.setUint8(44 + i, stamp.charCodeAt(i))
  const body = new Uint8Array(tiff.buffer)
  const out = new Uint8Array(2 + 2 + 2 + 6 + body.length)
  const v = new DataView(out.buffer)
  v.setUint16(0, 0xffd8)
  v.setUint16(2, 0xffe1)
  v.setUint16(4, 2 + 6 + body.length)
  out.set([0x45, 0x78, 0x69, 0x66, 0, 0], 6)
  out.set(body, 12)
  return out.buffer
}

describe('exifDateTimeOriginal', () => {
  it('reads a little-endian capture time as local time', () => {
    expect(exifDateTimeOriginal(jpeg(true))).toEqual(new Date(2026, 11, 5, 17, 2, 11))
  })
  it('reads a big-endian capture time as local time', () => {
    expect(exifDateTimeOriginal(jpeg(false))).toEqual(new Date(2026, 11, 5, 17, 2, 11))
  })
  it('gives null for a PNG', () => {
    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0])
    expect(exifDateTimeOriginal(png.buffer)).toBeNull()
  })
  it('gives null for a JPEG without APP1', () => {
    const j = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xda, 0, 2])
    expect(exifDateTimeOriginal(j.buffer)).toBeNull()
  })
  it('gives null for a truncated or empty buffer, or a bad date', () => {
    expect(exifDateTimeOriginal(new ArrayBuffer(0))).toBeNull()
    expect(exifDateTimeOriginal(jpeg(true).slice(0, 40))).toBeNull()
    expect(exifDateTimeOriginal(jpeg(true, '0000:00:00 00:00:00'))).toBeNull()
    expect(exifDateTimeOriginal(jpeg(true, '2026:02:31 10:00:00'))).toBeNull()
  })
})
