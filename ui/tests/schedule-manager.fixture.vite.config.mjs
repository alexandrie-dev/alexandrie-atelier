import { resolve } from 'node:path';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

const ui = resolve(import.meta.dirname, '..');
export default defineConfig({
  root: resolve(ui, 'tests'),
  plugins: [react()],
  resolve: { alias: [
    { find: '~/components/settings/settingsLayout', replacement: resolve(ui, 'tests/schedule-manager.stubs.tsx') },
    { find: '~/components/ui/button', replacement: resolve(ui, 'tests/schedule-manager.stubs.tsx') },
    { find: '~', replacement: resolve(ui, 'src/t3/base/web') },
  ] },
  build: {
    outDir: process.env.SCHEDULE_FIXTURE_DIST,
    emptyOutDir: true,
    rollupOptions: { input: resolve(ui, 'tests/schedule-manager.fixture.html') },
  },
});
