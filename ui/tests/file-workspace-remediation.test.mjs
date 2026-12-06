import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { test } from 'node:test';
import { loadConfigFromFile } from 'vite';
import { FileSaveCoordinator } from '../src/t3/base/web/components/files/fileSaveCoordinator.ts';

const ui = resolve(import.meta.dirname, '..');

test('09-01/03/04 explain empty, ignored, and limited file listings', async () => {
  const source = await readFile(resolve(ui, 'src/t3/base/web/components/files/FileBrowserPanel.tsx'), 'utf8');
  assert.match(source, /This project folder is empty\./);
  assert.match(source, /Expand all skips ignored folders such as node_modules/);
  assert.match(source, /Search results are limited; this list may not include every matching file/);
  assert.match(source, /search a narrower folder/);
});

test('09-05 shows a direct read retry in the failed file preview', async () => {
  const source = await readFile(resolve(ui, 'src/t3/base/web/components/files/FilePreviewPanel.tsx'), 'utf8');
  assert.match(source, /file\.error && file\.data === null/);
  assert.match(source, /<T>Retry reading file<\/T>/);
  assert.match(source, /onClick=\{\(\) => file\.refresh\(\)\}/);
});

test('09-08 opens supported HTML artifact links in isolated preview and keeps browser menu', async () => {
  const { config } = await loadConfigFromFile(
    { command: 'build', mode: 't3' },
    resolve(ui, 'vite.config.ts'),
    ui,
    'silent',
    undefined,
    'runner',
  );
  const plugin = config.plugins.find((entry) => entry.name === 'hoh-t3-entry');
  assert.ok(plugin);
  const transformed = async (relative) => {
    const id = resolve(ui, relative);
    return (await plugin.transform.call({}, await readFile(id, 'utf8'), id)).code;
  };
  const markdown = await transformed('src/t3/base/web/components/ChatMarkdown.tsx');
  const link = await transformed('src/t3/base/web/components/chat/MarkdownFileLink.tsx');
  assert.match(markdown, /isTauri\(\)[\s\S]*?\/\^\(Linux\|Mac\)\/\.test\(navigator\.platform\)/);
  assert.match(markdown, /showHtmlVisuals = htmlPreviewThread !== undefined && renderInsights && !isStreaming/);
  assert.match(markdown, /autoOpen=\{htmlPlacement === "visual"\}/);
  assert.match(link, /if \(onPreviewHtml\) \{\s*onPreviewHtml\(\);\s*return;/);
  assert.match(link, /Open in integrated browser/);
});

test('09-09 announces successful clipboard and native path copies', async () => {
  const { config } = await loadConfigFromFile(
    { command: 'build', mode: 't3' },
    resolve(ui, 'vite.config.ts'),
    ui,
    'silent',
    undefined,
    'runner',
  );
  const plugin = config.plugins.find((entry) => entry.name === 'hoh-t3-entry');
  const id = resolve(ui, 'src/t3/base/web/components/chat/MarkdownFileLink.tsx');
  const link = (await plugin.transform.call({}, await readFile(id, 'utf8'), id)).code;
  assert.equal((link.match(/Copied (?:relative|full) path/g) ?? []).length, 4);
  assert.equal((link.match(/type: "success"/g) ?? []).length, 2);
});

test('09-16 retries the exact unsaved draft and keeps it pending until confirmed', async () => {
  const calls = [];
  const pending = [];
  let failures = 1;
  const coordinator = new FileSaveCoordinator({
    debounceMs: 60_000,
    persist: async (contents) => {
      calls.push(contents);
      if (failures-- > 0) return { _tag: 'Failure', cause: new Error('synthetic write failure') };
      return { _tag: 'Success', value: undefined };
    },
    onPendingChange: (value) => pending.push(value),
    onConfirmed: () => true,
  });
  coordinator.change('current synthetic draft');
  coordinator.flush();
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(coordinator.unconfirmedContents, 'current synthetic draft');
  assert.equal(pending.at(-1), true);
  coordinator.flush();
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.deepEqual(calls, ['current synthetic draft', 'current synthetic draft']);
  assert.equal(coordinator.unconfirmedContents, null);
  assert.equal(pending.at(-1), false);
  coordinator.dispose();
});

test('09-16 retains and retries the draft when the save operation rejects', async () => {
  const calls = [];
  let failures = 1;
  const coordinator = new FileSaveCoordinator({
    debounceMs: 60_000,
    persist: async (contents) => {
      calls.push(contents);
      if (failures-- > 0) throw new Error('synthetic transport failure');
      return { _tag: 'Success', value: undefined };
    },
    onPendingChange: () => {},
    onConfirmed: () => true,
  });
  coordinator.change('draft kept after rejected save');
  coordinator.flush();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(coordinator.unconfirmedContents, 'draft kept after rejected save');

  coordinator.flush();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(calls, ['draft kept after rejected save', 'draft kept after rejected save']);
  assert.equal(coordinator.unconfirmedContents, null);
  coordinator.dispose();
});

test('09-14 refresh changes the workspace asset query and selected preview revision', async () => {
  const source = await readFile(resolve(ui, 'src/t3/base/web/components/files/FilePreviewPanel.tsx'), 'utf8');
  assert.match(source, /const revision = `\$\{props\.workspaceMutationId \?\? "initial"\}:\$\{props\.refreshRevision\}`/);
  assert.match(source, /const refreshKey = `\$\{props\.workspaceMutationId \?\? "initial"\}:\$\{props\.refreshRevision\}`/);
  assert.match(source, /setFileRefreshRevision\(\(value\) => value \+ 1\)/);
  assert.equal((source.match(/refreshRevision=\{fileRefreshRevision\}/g) ?? []).length, 3);
  const browser = await readFile(resolve(ui, 'src/t3/base/web/components/files/FileBrowserPanel.tsx'), 'utf8');
  assert.match(browser, /function RefreshFilesButton[\s\S]*?onClick=\{props\.onRefresh\}/);
  assert.match(browser, /onRefreshSelectedFile\?\.\(\)/);
  assert.match(source, /onRefreshSelectedFile: \(\) =>[\s\S]*?setManualImageRefresh\(\{ path: absolutePath, token: crypto\.randomUUID\(\) \}\)/);
});

test('09-20 labels the Markdown source view and exposes its editor beside the preview toggle', async () => {
  const { config } = await loadConfigFromFile(
    { command: 'build', mode: 't3' },
    resolve(ui, 'vite.config.ts'),
    ui,
    'silent',
    undefined,
    'runner',
  );
  const plugin = config.plugins.find((entry) => entry.name === 'hoh-t3-entry');
  assert.ok(plugin);
  const id = resolve(ui, 'src/t3/base/web/components/files/FilePreviewPanel.tsx');
  const panel = (await plugin.transform.call({}, await readFile(id, 'utf8'), id)).code;
  assert.match(panel, /Show markdown source/);
  assert.match(panel, /canWriteFiles = hasFileWriteScope && \(environmentId !== "hoh-local" \|\| file\.data\?\.fileRevision !== undefined\)/);
  assert.match(panel, /readOnly=\{file\.data\.truncated \|\| isHostFile \|\| !canWriteFiles\}/);
  assert.match(panel, /canEditMarkdownInExternalEditor \? \{ primaryText: gt\("Edit source"\) \}/);
  assert.match(panel, /rendered && canEditMarkdownSource[\s\S]*?<T>Edit source<\/T>/);
  assert.match(panel, /contentFocusRef\.current\?\.focus\(\);[\s\S]*?setRenderedPreferred\(false\)/);
});

test('09-12/13 put size-limit and expired-preview recovery in the outer HTML preview shell', async () => {
  const component = await readFile(resolve(ui, 'src/t3-entry/preview/HtmlDocument.tsx'), 'utf8');
  const backend = await readFile(resolve(ui, '../apps/hoh-desktop/src/html_preview.rs'), 'utf8');
  assert.match(component, /HTML preview is limited to 2 MiB/);
  assert.match(component, /Open source in Files/);
  assert.match(component, /event\.source === frame\.current\?\.contentWindow/);
  assert.match(component, /This HTML preview expired\. Reload it to open the current file\./);
  assert.match(component, /Reload preview/);
  assert.match(backend, /hoh-preview-unavailable/);
  assert.match(backend, /expired_html_preview_returns_unavailable_for_the_shell_to_reload/);
});

test('09-17 Quick View selects file links before opening the full conversation', async () => {
  const dialog = await readFile(resolve(ui, 'src/t3-entry/hoh-screens/QuickViewDialog.tsx'), 'utf8');
  const store = await readFile(resolve(ui, 'src/t3-entry/hoh-screens/quick-view-store.ts'), 'utf8');
  assert.match(dialog, /continueFromQuickViewFileLink\(event\.target, openFullConversation\)/);
  assert.match(store, /target\.closest\('\.chat-markdown-file-link'\)/);
  assert.match(store, /window\.setTimeout\(openFullConversation, 0\)/);
});

test('09-16/18 keep recovery actions on the selected draft and missing-file surface', async () => {
  const { config } = await loadConfigFromFile(
    { command: 'build', mode: 't3' },
    resolve(ui, 'vite.config.ts'),
    ui,
    'silent',
    undefined,
    'runner',
  );
  const plugin = config.plugins.find((entry) => entry.name === 'hoh-t3-entry');
  const id = resolve(ui, 'src/t3/base/web/components/files/FilePreviewPanel.tsx');
  const panel = (await plugin.transform.call({}, await readFile(id, 'utf8'), id)).code;
  const browser = await readFile(resolve(ui, 'src/t3/base/web/components/files/FileBrowserPanel.tsx'), 'utf8');
  assert.match(panel, /Your draft is still here, but it could not be saved\./);
  assert.match(panel, /<T>Retry save<\/T>/);
  assert.match(panel, /retryFileSaveSession\(\{ environmentId, cwd, relativePath \}\)/);
  assert.match(panel, /<T>Find file in Files<\/T>/);
  assert.match(browser, /data-file-search-input/);
});
