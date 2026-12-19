import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// Tauri serves the built files from a custom protocol; the dev server is only
// used with `pnpm tauri dev` and binds to localhost.
export default defineConfig({
  plugins: [svelte()],
  clearScreen: false,
  server: { host: '127.0.0.1', port: 5173, strictPort: true },
  build: { target: 'safari16', outDir: 'dist', emptyOutDir: true, sourcemap: false },
  test: { include: ['tests/**/*.test.ts'], environment: 'node' },
});
