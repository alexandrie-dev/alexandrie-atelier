import { resolve } from 'node:path';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';
import aliases from '../src/t3/aliases.json';

const ui = resolve(import.meta.dirname, '..');
const resolveAliases = Object.entries(aliases).map(([name, target]) => name === '~'
  ? { find: /^~\//, replacement: resolve(ui, target) + '/' }
  : { find: new RegExp('^' + name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '$'), replacement: resolve(ui, target) });

export default defineConfig({
  base: '/',
  plugins: [react()],
  resolve: { alias: resolveAliases },
  root: resolve(import.meta.dirname, '..'),
  build: {
    outDir: process.env.HOH_PREVIEW_FIXTURE_DIST,
    emptyOutDir: true,
    rolldownOptions: { input: { index: resolve(import.meta.dirname, 'preview-followthrough.fixture.html') } },
  },
});
