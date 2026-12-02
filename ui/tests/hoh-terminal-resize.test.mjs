import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';

const terminal = await readFile(new URL('../src/t3/base/client-runtime/state/terminal.ts', import.meta.url), 'utf8');

test('05-10 retries after two resize failures, without a new size report, and writes initial input once', async () => {
  const ast = ts.createSourceFile('terminal.ts', terminal, ts.ScriptTarget.Latest, true);
  const session = ast.statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'createTerminalSession');
  const declaration = session.body.statements
    .filter(ts.isVariableStatement)
    .flatMap(statement => [...statement.declarationList.declarations])
    .find(item => ts.isIdentifier(item.name) && item.name.text === 'sendResize');
  assert.ok(declaration?.initializer);
  const javascript = ts.transpileModule(`(${declaration.initializer.getText(ast)})`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.None },
  }).outputText.replace(/^"use strict";\s*/, '');
  const timers = [];
  const setFakeTimeout = (callback, delay) => {
    const timer = { callback, delay, cleared: false };
    timers.push(timer);
    return timer;
  };
  const clearFakeTimeout = timer => { if (timer) timer.cleared = true; };
  const resizeResults = [
    { _tag: 'Failure', cause: 'temporarily unavailable' },
    { _tag: 'Failure', cause: 'temporarily unavailable' },
    { _tag: 'Success', value: undefined },
  ];
  const writes = [];
  let resizeCalls = 0;
  const context = {
    environmentId: 'hoh-local', threadId: 'chat', terminalId: 'terminal',
    generation: 1, commandRegistry: {}, gridSize: { cols: 80, rows: 24 }, gridMeasured: true,
    options: { initialInput: 'npm run start', canOperate: () => true },
    atoms: { resize: 'resize', write: 'write' },
    runAtomCommand: (_registry, atom, { input }) => {
      if (atom === 'resize') { resizeCalls += 1; return Promise.resolve(resizeResults.shift()); }
      writes.push(input.data);
      return Promise.resolve({ _tag: 'Success', value: undefined });
    },
    isAtomCommandInterrupted: () => false,
    setTimeout: setFakeTimeout, clearTimeout: clearFakeTimeout,
  };
  const names = Object.keys(context);
  const sendResize = new Function(...names,
    `let shellResized = null; let resizeRetryTimer = null; let resizeRetryAttempt = 0; let initialInputPending = true; let sendResize; const clearResizeRetry = () => { if (resizeRetryTimer !== null) clearTimeout(resizeRetryTimer); resizeRetryTimer = null; }; sendResize = ${javascript}; return sendResize;`,
  )(...Object.values(context));
  assert.equal(typeof sendResize, 'function', javascript);
  const flush = async () => { await Promise.resolve(); await Promise.resolve(); };
  sendResize();
  await flush();
  assert.equal(timers.filter(timer => !timer.cleared).length, 1);
  for (let failure = 0; failure < 2; failure += 1) {
    const timer = timers.findLast(candidate => !candidate.cleared && !candidate.fired);
    assert.ok(timer, `retry ${failure + 1} was scheduled without a resize event`);
    timer.fired = true;
    timer.callback();
    await flush();
  }
  assert.equal(resizeCalls, 3);
  assert.deepEqual(writes, ['npm run start']);
  assert.equal(timers.filter(timer => !timer.cleared && !timer.fired).length, 0);
});
