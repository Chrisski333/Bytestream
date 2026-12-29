/// <reference types="vitest/config" />
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';

export default defineConfig({
  plugins: [svelte()],
  // Keep error messages of the Rust compiler visible during development.
  clearScreen: false,
  server: {
    // Must match `devUrl` in tauri.conf.json.
    port: 1420,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**', '**/crates/**', '**/target/**'] },
  },
  build: {
    // The oldest web views in use: WebView2 updates itself, macOS 11+ and
    // WebKitGTK 2.40+ on Linux.
    target: ['es2022', 'chrome111', 'safari16'],
  },
  test: { include: ['src/**/*.test.ts'] },
});
