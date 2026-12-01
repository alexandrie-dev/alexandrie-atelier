import { realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { searchForWorkspaceRoot } from 'vite';
import { defineConfig } from 'vitest/config';
import { playwright } from '@vitest/browser-playwright';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { atelierAliases } from './vitest.config.mjs';

export default defineConfig({
  // Match Atelier's production T3 React Compiler transform.
  plugins: [react({ compiler: true }), tailwindcss()],
  cacheDir: './node_modules/.vite-t3-browser',
  server: {
    fs: {
      allow: [
        searchForWorkspaceRoot(process.cwd()),
        realpathSync(fileURLToPath(new URL('../../node_modules/pdfjs-dist/', import.meta.url))),
      ],
    },
  },
  optimizeDeps: {
    include: [
      '@base-ui/react/dialog',
      '@base-ui/react/scroll-area',
      '@base-ui/react/toast',
      'pdfjs-dist/legacy/build/pdf.mjs',
    ],
  },
  resolve: {
    // Effect's Redacted values must be created and read by the same module instance.
    dedupe: ['effect', 'react', 'react-dom'],
    alias: [
      { find: /^vite-plus\/test\/browser$/, replacement: 'vitest/browser' },
      ...atelierAliases,
    ],
  },
  test: {
    include: ['browser/**/*.browser.test.{ts,tsx}'],
    setupFiles: ['browser/browserSetup.ts'],
    maxWorkers: 2,
    browser: {
      enabled: true,
      headless: true,
      provider: playwright({ launchOptions: { executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome', args: ['--no-sandbox'] } }),
      commands: { resetPointer: async ({ page }) => { await page.mouse.move(-1, -1); } },
      instances: [{ browser: 'chromium' }],
    },
  },
});
