<script lang="ts" module>
  /** A photo picked and downsized in the browser, not yet uploaded. */
  export interface PickedPhoto {
    blob: Blob
    /** The EXIF time if it is recent, else now (`source: 'check'`). */
    tsMs: number
    source: 'photo' | 'check'
  }
</script>

<script lang="ts">
  import { onDestroy } from 'svelte'
  import { exifDateTimeOriginal } from '../../lib/exif'
  import { fitWithin, photoTime } from '../../lib/meter'

  interface Props {
    /** The stored photo's name, when editing. */
    existing?: string | null
    /** What the photo is of, for the labels: "meter" or "slip". */
    of?: string
    onpick: (p: PickedPhoto) => void
    onclear: () => void
  }
  let { existing = null, of = 'meter', onpick, onclear }: Props = $props()

  const UNREADABLE = "This photo format can't be read here. Use a JPEG or a screenshot."
  const JPEG_QUALITY = 0.85

  let url = $state<string | null>(null)
  let busy = $state(false)
  let error = $state<string | null>(null)
  let cleared = $state(false)
  const shown = $derived(url ?? (existing && !cleared ? `/api/meter/photos/${existing}` : null))

  function setUrl(next: string | null) {
    if (url) URL.revokeObjectURL(url)
    url = next
  }
  onDestroy(() => setUrl(null))

  /** Decodes (EXIF orientation applied), downsizes and re-encodes as JPEG. */
  async function toJpeg(file: File): Promise<Blob> {
    const bmp = await createImageBitmap(file, { imageOrientation: 'from-image' })
    try {
      const { w, h } = fitWithin(bmp.width, bmp.height)
      const canvas = document.createElement('canvas')
      canvas.width = w
      canvas.height = h
      const ctx = canvas.getContext('2d')
      if (!ctx) throw new Error('no canvas')
      ctx.drawImage(bmp, 0, 0, w, h)
      return await new Promise<Blob>((ok, fail) =>
        canvas.toBlob((b) => (b ? ok(b) : fail(new Error('could not encode'))), 'image/jpeg', JPEG_QUALITY),
      )
    } finally {
      bmp.close()
    }
  }

  async function pick(e: Event) {
    const input = e.currentTarget as HTMLInputElement
    const file = input.files?.[0]
    input.value = ''
    if (!file) return
    busy = true
    error = null
    try {
      // EXIF first: re-encoding strips it
      const time = photoTime(exifDateTimeOriginal(await file.arrayBuffer()), Date.now())
      let blob: Blob
      try {
        blob = await toJpeg(file)
      } catch {
        error = UNREADABLE
        return
      }
      setUrl(URL.createObjectURL(blob))
      cleared = false
      onpick({ blob, ...time })
    } finally {
      busy = false
    }
  }

  function clear() {
    setUrl(null)
    cleared = true
    error = null
    onclear()
  }
</script>

<div class="photo-input">
  <div class="pick">
    <label class="btn">
      Take photo
      <input class="sr-only" type="file" accept="image/*" capture="environment" onchange={pick} disabled={busy} />
    </label>
    <label class="btn">
      Upload
      <input class="sr-only" type="file" accept="image/jpeg,image/png,image/webp,image/heic" onchange={pick} disabled={busy} />
    </label>
    {#if shown}
      <button type="button" class="btn quiet" onclick={clear}>Remove photo</button>
    {/if}
    {#if busy}<span class="hint">Reading the photo…</span>{/if}
  </div>
  {#if error}<p class="err" role="alert">{error}</p>{/if}
  {#if shown}
    <a class="preview" href={shown} target="_blank" rel="noopener">
      <img src={shown} alt="Photo of the {of}" />
    </a>
  {/if}
</div>

<style>
  .photo-input {
    display: grid;
    gap: 8px;
    min-width: 0;
  }
  .pick {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .btn {
    font: inherit;
    font-size: 0.8125rem;
    color: var(--text);
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
    border-radius: 8px;
    padding: 7px 12px;
    cursor: pointer;
  }
  .btn:focus-within {
    outline: 2px solid var(--grid);
    outline-offset: 2px;
  }
  .btn.quiet {
    background: none;
    color: var(--muted);
  }
  .hint {
    font-size: 0.75rem;
    color: var(--muted);
  }
  .err {
    margin: 0;
    font-size: 0.8125rem;
    color: #fca5a5;
  }
  .preview {
    display: block;
    border-radius: 10px;
    overflow: hidden;
    border: 1px solid var(--line);
    background: var(--bg);
  }
  .preview img {
    display: block;
    width: 100%;
    max-height: 420px;
    object-fit: contain;
  }
</style>
