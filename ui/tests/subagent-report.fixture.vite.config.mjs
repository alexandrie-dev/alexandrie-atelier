import { resolve } from 'node:path';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

const ui = resolve(import.meta.dirname, '..');
const stubs = resolve(ui, 'tests/subagent-report.stubs.tsx');
export default defineConfig({
  root: resolve(ui, 'tests'),
  plugins: [react(), {
    name: 'subagent-report-fixture-stubs',
    enforce: 'pre',
    resolveId(source) {
      if ([
        'gt-react',
        '@t3tools/client-runtime/state/subagent-display',
        '@t3tools/client-runtime/state/thread-execution',
        '@t3tools/shared/model',
      ].includes(source) || /(?:ThreadHoverCard|middle-truncate|ProviderInstanceIcon|TraitsSpeed|providerInstances|lib\/utils)(?:\.tsx?)?$/.test(source)) {
        return stubs;
      }
    },
  }],
  build: {
    outDir: process.env.SUBAGENT_REPORT_DIST,
    emptyOutDir: true,
    rollupOptions: { input: resolve(ui, 'tests/subagent-report.fixture.html') },
  },
});
