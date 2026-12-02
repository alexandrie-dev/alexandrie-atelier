import { mergeConfig } from 'vite';
import base from '../vite.config.ts';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ui = resolve(fileURLToPath(new URL('..', import.meta.url)));

export default (environment) => mergeConfig(base(environment), {
  appType: 'mpa',
  build: {
    rollupOptions: { input: resolve(ui, 'tests/codex-setup-auth.fixture.html') },
  },
});
