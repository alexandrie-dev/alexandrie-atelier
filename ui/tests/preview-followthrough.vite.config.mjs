import { resolve } from 'node:path';
import { t3Config } from '../src/t3-entry/vite.ts';

const config = t3Config();

export default {
  ...config,
  publicDir: false,
  plugins: config.plugins.filter((plugin) => plugin.name !== 'hoh-t3-page'),
  build: {
    ...config.build,
    outDir: process.env.HOH_PREVIEW_FIXTURE_DIST,
    emptyOutDir: true,
    rolldownOptions: { input: { index: resolve(import.meta.dirname, 'preview-followthrough.fixture.html') } },
  },
};
