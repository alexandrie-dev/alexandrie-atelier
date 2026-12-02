import { mergeConfig } from 'vite';
import { resolve } from 'node:path';
import base from '../../vite.config.ts';

export default (environment) => mergeConfig(base(environment), {
  cacheDir: process.env.HOH_STORAGE_EDGES_VITE_CACHE,
  build: {
    rollupOptions: {
      input: {
        index: resolve(import.meta.dirname, '../../index.html'),
        storageEdges: resolve(import.meta.dirname, 'storage-edges.fixture.html'),
      },
    },
  },
});
