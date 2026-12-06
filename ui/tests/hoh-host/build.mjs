// Compiles ui/src/hoh-host/*.ts (without the Tauri bridge) to ES modules for node:test.
import { mkdtemp, readdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from 'vite';

const require = createRequire(import.meta.url);
const ts = require('../../node_modules/typescript');
const SOURCE = fileURLToPath(new URL('../../src/hoh-host/', import.meta.url));
const UI = resolve(SOURCE, '../..');
const SEARCH_SOURCE = 'thread-search.ts';
const TITLE_SOURCE = 'chat-title.ts';
const CONTEXT_SOURCE = 'prompt-context.ts';
const PULL_REQUEST_SOURCE = 'pull-request-links.ts';
const PROJECT_ICON_SOURCE = 'project-icon.ts';
const TERMINAL_SOURCE = 'workspace-terminals.ts';

export async function buildHost(extraEntries = {}) {
  const out = await mkdtemp(join(process.env.TMPDIR || '/dev/shm/hoh', 'hoh-host-'));
  await writeFile(join(out, 'package.json'), '{"type":"module"}');
  for (const name of await readdir(SOURCE)) {
    if (!name.endsWith('.ts') || ['tauri.ts', SEARCH_SOURCE, TITLE_SOURCE, CONTEXT_SOURCE, PULL_REQUEST_SOURCE, PROJECT_ICON_SOURCE, TERMINAL_SOURCE].includes(name)) continue;
    const source = await readFile(join(SOURCE, name), 'utf8');
    const { outputText, diagnostics } = ts.transpileModule(source, {
      fileName: name,
      reportDiagnostics: true,
      compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, rewriteRelativeImportExtensions: true, verbatimModuleSyntax: false },
    });
    if (diagnostics?.length) throw new Error(`${name}: ${diagnostics.map(d => ts.flattenDiagnosticMessageText(d.messageText, '\n')).join('; ')}`);
    await writeFile(join(out, name.replace(/\.ts$/, '.js')), outputText);
  }
  // Bundle the adapters that use the same contracts and helpers as the T3 UI.
  const aliases = JSON.parse(await readFile(join(UI, 'src/t3/base/aliases.json'), 'utf8'));
  const buildAliases = [
    '@t3tools/contracts/settings',
    '@t3tools/contracts',
    ...Object.keys(aliases).filter(name => name.startsWith('@t3tools/shared/') || name.startsWith('@t3tools/source-control-')),
  ];
  await symlink(join(UI, 'node_modules'), join(out, 'node_modules'), 'dir');
  const wire = join(out, 'wire.js');
  await build({
    root: UI, configFile: false, envFile: false, publicDir: false, logLevel: 'error',
    // Keep typed RpcFailure instances shared with the transpiled in-process wire server.
    resolve: { alias: { ...Object.fromEntries(buildAliases.map(name => [name, resolve(UI, aliases[name])])), './wire.ts': wire } },
    build: {
      ssr: true,
      outDir: out, emptyOutDir: false, minify: false,
      rolldownOptions: {
        external: [wire],
        input: {
          'thread-search': join(SOURCE, SEARCH_SOURCE),
          'chat-title': join(SOURCE, TITLE_SOURCE),
          'prompt-context': join(SOURCE, CONTEXT_SOURCE),
          'pull-request-links': join(SOURCE, PULL_REQUEST_SOURCE),
          'project-icon': join(SOURCE, PROJECT_ICON_SOURCE),
          'workspace-terminals': join(SOURCE, TERMINAL_SOURCE),
          ...Object.fromEntries(Object.entries(extraEntries).map(([key, path]) => [key, resolve(UI, path)])),
        },
        output: { entryFileNames: '[name].js' },
      },
    },
  });
  return {
    dir: out,
    load: name => import(pathToFileURL(join(out, name + '.js')).href),
  };
}
