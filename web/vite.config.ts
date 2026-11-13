import { svelte } from '@sveltejs/vite-plugin-svelte'
import { defineConfig } from 'vitest/config'
import { writeFileSync } from 'node:fs'

// emptyOutDir wipes dist/.gitkeep (tracked so rust-embed has a folder); restore it.
const keepGitkeep = {
  name: 'keep-gitkeep',
  closeBundle() {
    writeFileSync('dist/.gitkeep', '')
  },
}

// https://vite.dev/config/
export default defineConfig({
  plugins: [svelte(), keepGitkeep],
  server: {
    proxy: { '/api': 'http://localhost:8080' },
  },
  test: { include: ['src/**/*.test.ts'] },
})
