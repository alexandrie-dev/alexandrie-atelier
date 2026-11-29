import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import { test } from 'node:test';
import { buildHost } from './hoh-host/build.mjs';

test('completed assistant images are captured without a timeline or preview', async t => {
  const host = await buildHost({ 'markdown-pipeline': 'src/t3/shared/markdownPipeline.ts' });
  t.after(() => rm(host.dir, { recursive: true, force: true }));
  const { createImageSnapshotCapture } = await host.load('image-snapshots');
  const { chatMarkdownImageSources } = await host.load('markdown-pipeline');
  const saved = [];
  const capture = createImageSnapshotCapture(
    chatMarkdownImageSources,
    src => src.startsWith('/') ? decodeURIComponent(src) : undefined,
    async image => {
      saved.push(image);
      if (image.path === '/tmp/screens/first.png') throw new Error('Source already disappeared');
    },
  );
  const notify = (text, type = 'assistant/message', sessionId = 'test-chat') => capture({
    method: 'session.event',
    params: { sessionId, event: { type, data: { message: { content: [{ type: 'text', text }] } } } },
  });
  notify('![user image](/tmp/user.png)', 'user/message');
  notify([
    '![screenshot](/tmp/screens/first.png) ![repeat](/tmp/screens/first.png)',
    '![other image][reference]',
    '<img src="/tmp/final.webp" alt="final result">',
    '![external URL](https://example.test/image.png) ![relative](relative.png)',
    '`![code example](/tmp/example.png)`',
    '',
    '<picture>',
    '  <source media="(prefers-color-scheme: dark)" srcset="/tmp/dark.png">',
    '  <source media="(prefers-color-scheme: light)" srcset="/tmp/light.png">',
    '  <img src="/tmp/fallback.png" alt="both themes">',
    '</picture>',
    '',
    '[reference]: </tmp/screen with spaces.png>',
  ].join('\n'));
  notify('![other chat](/tmp/screens/first.png)', 'assistant/message', 'second-chat');
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(saved, [
    { sessionId: 'test-chat', path: '/tmp/screens/first.png' },
    { sessionId: 'test-chat', path: '/tmp/screen with spaces.png' },
    { sessionId: 'test-chat', path: '/tmp/final.webp' },
    { sessionId: 'test-chat', path: '/tmp/fallback.png' },
    { sessionId: 'test-chat', path: '/tmp/dark.png' },
    { sessionId: 'test-chat', path: '/tmp/light.png' },
    { sessionId: 'second-chat', path: '/tmp/screens/first.png' },
  ]);

  saved.length = 0;
  notify(Array.from({ length: 40 }, (_, index) => `![image](/tmp/image-${index}.png)`).join('\n'));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(saved.length, 32);
  assert.equal(saved[31].path, '/tmp/image-31.png');
});
