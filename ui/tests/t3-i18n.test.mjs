import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import test from 'node:test';
import ts from 'typescript';

const require = createRequire(import.meta.url);
const sourcePath = resolve(import.meta.dirname, '../src/t3/base/shims/gt-i18n.ts');
const source = await readFile(sourcePath, 'utf8');
const js = ts.transpileModule(source, {
  fileName: sourcePath,
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText;
const i18n = { exports: {} };
Function('exports', 'require', js)(i18n.exports, id => id === '../web/branding'
  ? { APP_BASE_NAME: 'Atelier' }
  : require(id));

test('Russian dictionary covers shared visible controls and key errors while technical values fall through', () => {
  assert.equal(i18n.exports.lookup('ru', 'Language'), 'Язык');
  assert.equal(i18n.exports.lookup('ru', 'System default follows your browser or OS language.'), 'Системный язык браузера или операционной системы.');
  assert.equal(i18n.exports.lookup('ru', 'Provider turn failed.'), 'Не удалось получить ответ от исполнителя.');
  assert.equal(i18n.exports.lookup('ru', '/work/project'), undefined);
  assert.equal(i18n.exports.lookup('ru', 'codex'), undefined);
});
