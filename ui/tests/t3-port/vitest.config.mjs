import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { configDefaults, defineConfig } from 'vitest/config';

const aliases = JSON.parse(readFileSync(new URL('../../src/t3/base/aliases.json', import.meta.url), 'utf8'));
const escapeRegExp = (value) => value.replace(/[.*+?{}$^()|[\]\\]/g, '\\$&');

export const atelierAliases = [
  { find: /^vite-plus\/test$/, replacement: fileURLToPath(import.meta.resolve('vitest')) },
  ...Object.entries(aliases).map(([name, file]) => {
    const path = fileURLToPath(new URL('../../' + file, import.meta.url));
    return name === '~'
      ? { find: /^~\//, replacement: path + '/' }
      : { find: new RegExp('^' + escapeRegExp(name) + '$'), replacement: path };
  }),
];

export default defineConfig({
  resolve: { alias: atelierAliases },
  test: { maxWorkers: 2, exclude: [...configDefaults.exclude, 'browser/**', '**/*.browser.test.*'] },
});
