import { resolve } from 'node:path';
import { build } from 'vite';

// Use the same theme, sizing, containment and keyboard bridge as T3's HtmlRenderFrame.
// The worker runs in a separate stdio process. It never runs in the renderer.
export async function buildVisualTools(outDir) {
  await build({
    configFile: false, publicDir: false, envFile: false,
    resolve: { alias: { './keybindings.ts': resolve(import.meta.dirname, '../../src/t3/base/shared/keybindingMatching.ts') } },
    build: {
      ssr: true, outDir, emptyOutDir: false,
      rolldownOptions: {
        input: resolve(import.meta.dirname, 'server.mjs'),
        output: { format: 'cjs', entryFileNames: 't3-assets/atelier-visuals.cjs' },
      },
    },
  });
}
