import { defineConfig } from 'vitest/config';
import { playwright } from '@vitest/browser-playwright';
import tailwindcss from '@tailwindcss/vite';
import { atelierAliases } from './vitest.config.mjs';

export default defineConfig({
  plugins: [tailwindcss()],
  cacheDir: './node_modules/.vite-t3-browser',
  optimizeDeps: { include: ['@base-ui/react/dialog', '@base-ui/react/scroll-area', '@base-ui/react/toast'] },
  resolve: {
    dedupe: ['react', 'react-dom'],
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
