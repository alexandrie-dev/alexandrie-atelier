import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { after, before, test } from 'node:test';
import { buildVisualTools } from '../../scripts/visuals/build.mjs';

let dir;
before(async () => {
  dir = await mkdtemp(join(tmpdir(), 'atelier-visual-tools-'));
  await buildVisualTools(dir);
});
after(async () => { if (dir) await rm(dir, { recursive: true, force: true }); });

// Drive the bundled MCP entrypoint over the same stdio channel as the desktop.
// Without Electron, publication should still succeed using the supplied height.
function server(t, session, mode = 'inline', executable = process.execPath) {
  const store = join(dir, session);
  const child = spawn(executable, [join(dir, 't3-assets/atelier-visuals.cjs'), store, session, mode], {
    stdio: ['pipe', 'pipe', 'inherit'], env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
  });
  const done = once(child, 'close');
  t.after(async () => { child.stdin.end(); assert.equal((await done)[0], 0); });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let id = 0;
  async function rpc(method, params) {
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\n');
    const reply = JSON.parse((await lines.next()).value);
    assert.equal(reply.id, id);
    assert.equal(reply.error, undefined);
    return reply.result;
  }
  return {
    rpc, store,
    render: args => rpc('tools/call', { name: 'html_render', arguments: { title: 'Visits', height: 345, ...args } }),
  };
}

test('the chat tools publish a conversation-bound document without exposing its markup or file path', async t => {
  const { rpc, render, store } = server(t, 'thread-a');
  const init = await rpc('initialize', { protocolVersion: '2025-03-26' });
  assert.equal(init.protocolVersion, '2025-03-26');
  assert.deepEqual((await rpc('tools/list')).tools.map(tool => tool.name), ['html_preview', 'html_render']);
  const html = '<svg id="chart"></svg><script>document.title="test"</script>';
  const result = await render({ html });
  const { attachmentId, height } = result.structuredContent.htmlRender;
  assert.equal(height, 345);
  const doc = await readFile(join(store, attachmentId + '.html'), 'utf8');
  assert.ok(doc.includes(html));
  assert.ok(doc.includes('--chart-1'));
  const hash = createHash('sha256').update('thread-a\0').update(doc).digest('hex');
  assert.equal(attachmentId, 'html-' + hash.slice(0, 32));
  assert.deepEqual(JSON.parse(result.content[0].text), result.structuredContent);
  assert.ok(!JSON.stringify(result).includes(dir));
  assert.ok(!JSON.stringify(result).includes('document.title'));
  assert.equal((await render({ html })).structuredContent.htmlRender.attachmentId, attachmentId);
  assert.deepEqual(await readdir(store), [attachmentId + '.html']);
  const other = await server(t, 'thread-b').render({ html });
  assert.notEqual(other.structuredContent.htmlRender.attachmentId, attachmentId);
});

test('inline-only chats cannot use the visual tools to read local data', async t => {
  const { render } = server(t, 'restricted');
  const path = join(dir, 'private.html');
  await writeFile(path, '<html>local only</html>');
  for (const args of [
    { path }, { path, html: '<svg/>' }, { html: '<img src="/tmp/local.png">' },
    { html: '<div style="height:100dvh">' }, { html: '<style>body{height:80vh}</style>' },
    { html: 'a'.repeat(512001) }, { html: ' ' }, { html: '<svg/>', title: ' ' },
  ]) assert.equal((await render(args)).isError, true);
  assert.equal((await render({ html: '<p>100vh</p>', height: 10 })).structuredContent.htmlRender.height, 80);
});

test('published local pages embed valid images and reject missing or mislabeled files', async t => {
  const { render, store } = server(t, 'full', 'full');
  const path = join(dir, 'chart.html'), image = join(dir, 'logo.svg');
  await writeFile(path, '<!doctype html><img src="' + image + '">');
  assert.equal((await render({ path })).isError, true);
  await writeFile(image, 'this is not an image');
  assert.equal((await render({ path })).isError, true);
  await writeFile(image, '<?xml version="1.0"?><!-- logo --><svg/>');
  const { attachmentId } = (await render({ path })).structuredContent.htmlRender;
  const html = await readFile(join(store, attachmentId + '.html'), 'utf8');
  assert.match(html, /data:image\/svg\+xml;base64,/);
  assert.ok(!html.includes(image));
});

test('the native preview includes the area below the fold and reports script output', {
  skip: !process.env.HOH_VISUAL_TEST_ELECTRON,
}, async t => {
  const { rpc, render } = server(t, 'capture', 'inline', process.env.HOH_VISUAL_TEST_ELECTRON);
  const html = '<div style="height:1050px"></div><script>console.log(typeof require, typeof window.atelierHost)</script>';
  const { content, structuredContent } = await rpc('tools/call', { name: 'html_preview', arguments: { html, width: 390, appearance: 'light' } });
  assert.equal(structuredContent, undefined);
  const preview = JSON.parse(content[0].text);
  assert.ok(preview.consoleMessages.some(m => m.text === 'undefined undefined'));
  assert.ok(preview.capturedHeight >= 1050);
  const png = Buffer.from(content[1].data, 'base64');
  assert.equal(png.readUInt32BE(16), 390);
  assert.equal(png.readUInt32BE(20), preview.capturedHeight);
  const { heights } = (await render({ html })).structuredContent.htmlRender;
  assert.ok(heights.length > 1 && heights.every(([,height]) => height >= 1050));
});
