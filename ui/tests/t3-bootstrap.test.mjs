import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import ts from 'typescript';

const entry = new URL('../src/t3-entry/bootstrap.ts', import.meta.url);
// The CommonJS transform leaves dynamic imports deferred, so the fixture can observe when T3 loads.
const { outputText } = ts.transpileModule(await readFile(entry, 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});

function boot(installDesktopHost, loadClient, showBootError) {
  Function('exports', 'require', outputText)({}, id => {
    if (id === './main') return { installDesktopHost };
    if (id === 'virtual:t3-main') return loadClient();
    if (id === '../t3/base/web/lib/bootError') return { showBootError };
    throw new Error('Unexpected bootstrap import: ' + id);
  });
}

test('loads T3 after the desktop host is ready and reports a rejected startup', async () => {
  const host = Promise.withResolvers();
  const startup = Promise.withResolvers();
  const errors = [];
  let loads = 0;
  boot(() => host.promise, () => {
    loads++;
    return { startup: startup.promise };
  }, error => errors.push(error));

  await setImmediate();
  assert.equal(loads, 0);
  host.resolve();
  await setImmediate();
  assert.equal(loads, 1);
  assert.deepEqual(errors, []);

  const failure = new Error('startup failed');
  startup.reject(failure);
  await setImmediate();
  assert.deepEqual(errors, [failure]);
});

test('reports failure to import the client through the boot screen', async () => {
  const failure = new Error('chunk unavailable');
  const reported = Promise.withResolvers();
  boot(async () => {}, () => { throw failure; }, reported.resolve);
  assert.equal(await reported.promise, failure);
});
