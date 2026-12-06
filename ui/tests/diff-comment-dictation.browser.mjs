import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer, request as unixRequest } from 'node:http';
import { extname, join, relative, resolve } from 'node:path';
import { chromium } from 'playwright-core';
import { encodeWhisperWav } from '../src/t3-entry/whisper/Wav.ts';
import { FakeEngine } from './hoh-host/fake-engine.mjs';

const dist = resolve(process.env.HOH_T3_DIST ?? 'ui/dist');
const rendererSocket = process.env.HOH_RENDERER_SOCKET;
const types = {
  '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml',
  '.json': 'application/json', '.wasm': 'application/wasm', '.woff2': 'font/woff2', '.png': 'image/png',
};
const project = '/workspace/diff-dictation';
const projectId = 'diff-fixture';
const threadId = 'review-chat';
const file = 'src/calculation.js';
const oldContents = 'function calculate() {\n  return fallback;\n}\n';
const newContents = 'function calculate() {\n  return current;\n}\n';
const patch = [
  `diff --git a/${file} b/${file}`,
  'index 2b482a2..1f820f8 100644',
  `--- a/${file}`, `+++ b/${file}`, '@@ -1,3 +1,3 @@',
  ' function calculate() {', '-  return fallback;', '+  return current;', ' }', '',
].join('\n');
const serverUrl = 'http://127.0.0.1:8765';
const retiredText = 'This belongs to the canceled line.';
const dictatedText = 'Preserve the previous calculation.';
const comment = 'Scope: ' + dictatedText;
const retiredTake = Promise.withResolvers();
const takes = [];
const engine = new FakeEngine();
engine.clock = Date.now() - 10_000;
engine.projectFolders.add(project);
Object.assign(engine.seed(threadId, 'Review chat', [
  ['working-directory/change', { cwd: project }], ['turn/start', { turn: 1 }],
  ['user/message', { id: 'initial-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Implement the calculation.' }] }],
  ['assistant/message', { turn: 1, step: 1, message: { id: 'initial-reply', content: [{ type: 'text', text: 'The calculation is ready.' }] } }],
  ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
]), { cwd: project, executor: 'claude', model: 'claude-sonnet' });

function renderFromSocket(url, navigation) {
  return new Promise((done, reject) => {
    const path = navigation ? '/t3.html' : url.pathname + url.search;
    const request = unixRequest({ socketPath: rendererSocket, path, headers: { Host: url.host } }, response => {
      const chunks = [];
      response.on('data', chunk => chunks.push(chunk));
      response.on('error', reject);
      response.on('end', () => done({
        status: response.statusCode,
        body: Buffer.concat(chunks),
        contentType: response.headers['content-type'] ?? 'application/octet-stream',
      }));
    });
    request.on('error', reject);
    request.end();
  });
}

const fixture = await mkdtemp('/tmp/hoh-diff-voice-');
const audioPath = join(fixture, 'microphone.wav');
const pcm = Float32Array.from({ length: 32_000 }, (_, index) => 0.1 * Math.sin(index * 2 * Math.PI * 440 / 16_000));
await writeFile(audioPath, Buffer.from(encodeWhisperWav([pcm]), 'base64'));
// AudioWorklet fetches are outside Playwright's page routing.
const renderer = createServer(async (request, response) => {
  try {
    const url = new URL(request.url ?? '/', 'http://127.0.0.1');
    const navigation = request.headers['sec-fetch-mode'] === 'navigate';
    if (rendererSocket) {
      const { status, body, contentType } = await renderFromSocket(url, navigation);
      response.writeHead(status ?? 500, { 'Content-Type': contentType }).end(body);
      return;
    }
    const resource = resolve(dist, navigation ? 'index.html' : url.pathname.slice(1));
    if (relative(dist, resource).startsWith('..')) {
      response.writeHead(403).end();
      return;
    }
    const body = await readFile(resource);
    response.writeHead(200, { 'Content-Type': types[extname(resource)] ?? 'application/octet-stream' }).end(body);
  } catch (error) {
    response.writeHead(error.code === 'ENOENT' ? 404 : 500).end();
  }
});
let browser;
let stopEvents;
try {
  renderer.listen(0, '127.0.0.1');
  await once(renderer, 'listening');
  const origin = `http://127.0.0.1:${renderer.address().port}`;
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, HOME: fixture },
    args: [
      '--disable-background-networking', '--no-proxy-server', '--use-fake-device-for-media-stream',
      '--use-fake-ui-for-media-stream', `--use-file-for-fake-audio-capture=${audioPath}`,
    ],
  });
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: 'en-US', colorScheme: 'dark' });
  await context.grantPermissions(['microphone'], { origin });
  await context.route(url => url.origin !== origin, route => route.abort());
  const page = await context.newPage();
  page.setDefaultTimeout(45_000);
  const errors = [];
  page.on('pageerror', error => {
    if (rendererSocket && error.message === 'WebSocket closed without opened.' && error.stack?.includes('/@vite/client')) return;
    errors.push(error.message);
  });
  const navigate = async (path, ready) => {
    await page.goto(`${origin}${path}`, { waitUntil: 'domcontentloaded' });
    if (rendererSocket) {
      const reload = page.getByRole('button', { name: 'Reload', exact: true });
      for (let attempt = 0; attempt < 2; attempt++) {
        await ready.or(reload).first().waitFor();
        if (await ready.isVisible()) break;
        await page.reload({ waitUntil: 'domcontentloaded' });
      }
    }
    await ready.waitFor();
  };
  stopEvents = await engine.subscribe(notification => {
    void page.evaluate(value => window.__diffVoiceNotify?.(value), notification).catch(() => undefined);
  });
  await page.exposeBinding('__diffVoiceRequest', async (_, method, params) => {
    if (method === 'hoh/executor/trust/get' || method === 'hoh/executor/trust/check') return { trusted: true, changed: false };
    if (method === 'hoh/voice/whisper') {
      if (params.action === 'getSettings') return { kind: 'settings', serverUrl };
      if (params.action === 'transcribe') {
        takes.push(params);
        const text = takes.length === 1 ? await retiredTake.promise : dictatedText;
        return { kind: 'transcript', text };
      }
    }
    try { return await engine.request(method, params); } catch (error) { return { probeError: String(error.message ?? error) }; }
  });
  await page.exposeBinding('__diffVoiceGit', (_, { cwd, query }) => {
    if (cwd !== project) return null;
    switch (query.action) {
      case 'status': return {
        isRepo: true, hasPrimaryRemote: false, isDefaultRef: false, refName: 'calculation',
        hasWorkingTreeChanges: true,
        workingTree: { rootPath: project, files: [{ path: file, insertions: 1, deletions: 1 }], insertions: 1, deletions: 1 },
        branchChanges: { baseRef: 'main', insertions: 1, deletions: 1 },
        hasUpstream: false, aheadCount: 0, behindCount: 0, pr: null,
      };
      case 'diffPreview': return {
        cwd, sources: [{
          id: 'fixture-diff', kind: query.sourceKind ?? 'branch-range', title: 'Changes',
          baseRef: 'main', headRef: 'd13d86509481088b74017f4bafd50f3a741d595a',
          diff: patch, diffHash: 'calculation-fixture', truncated: false,
        }],
      };
      case 'diffFileContents': return { oldContents, newContents };
      case 'branchCommits': return { commits: [], truncated: false };
      case 'listRefs': return { isRepo: true, hasPrimaryRemote: false, refs: [], nextCursor: null, totalCount: 0 };
      default: return null;
    }
  });
  await page.addInitScript(({ project, projectId, threadId }) => {
    if (!localStorage.getItem('t3code:client-settings:v1')) {
      localStorage.setItem('t3code:client-settings:v1', JSON.stringify({ onboardingCompletedAt: '2026-01-01T00:00:00.000Z' }));
    }
    if (!localStorage.getItem('hoh-host.projects.v1')) {
      localStorage.setItem('hoh-host.projects.v1', JSON.stringify({ projects: [{ id: projectId, title: 'Review project', workspaceRoot: project }], homes: { [threadId]: projectId } }));
    }
    const listeners = new Set();
    window.__diffVoiceNotify = notification => { for (const listener of listeners) listener(notification); };
    window.__diffVoiceFrames = 0;
    window.__diffVoiceTakes = 0;
    if (window.AudioWorkletNode) {
      const NativeWorklet = window.AudioWorkletNode;
      window.AudioWorkletNode = class extends NativeWorklet {
        constructor(...args) {
          super(...args);
          this.port.addEventListener('message', ({ data }) => {
            if (data instanceof Float32Array && data.some(sample => sample !== 0)) window.__diffVoiceFrames++;
          });
        }
      };
    }
    window.__HOH_T3_TEST_ENGINE__ = {
      request: async (method, params) => {
        if (method === 'hoh/voice/whisper' && params.action === 'transcribe') window.__diffVoiceTakes++;
        const result = await window.__diffVoiceRequest(method, params);
        if (result?.probeError) throw new Error(result.probeError);
        if (method === 'session/prompt') window.__diffVoicePromptAccepted = true;
        return result;
      },
      projectGit: input => window.__diffVoiceGit(input),
      environmentPlatform: async () => ({ os: 'linux', arch: 'x64' }),
      subscribe: async listener => { listeners.add(listener); return () => listeners.delete(listener); },
      subscribeStatus: async listener => { listener({ state: 'ready' }); return () => {}; },
      subscribeQuestions: async () => () => {}, answerQuestion: async () => {}, decideApproval: async () => {},
    };
  }, { project, projectId, threadId });

  const mode = page.getByRole('combobox', { name: 'Dictation shortcut mode' });
  await navigate('/settings/voice', mode);
  await mode.focus();
  await page.keyboard.press('Enter');
  const toggle = page.getByRole('option', { name: 'Press to start and stop' });
  await toggle.waitFor();
  await page.keyboard.press('End');
  await page.keyboard.press('Enter');
  await mode.getByText('Press to start and stop').waitFor();
  await mode.focus();
  await page.keyboard.press('Enter');
  await toggle.waitFor();
  await page.keyboard.press('Escape');
  await toggle.waitFor({ state: 'hidden' });

  await navigate(`/hoh-local/${threadId}`, page.getByText('The calculation is ready.', { exact: true }));
  const details = page.getByRole('button', { name: 'Toggle chat details panel', exact: true });
  if ((await details.getAttribute('aria-pressed')) !== 'true') await details.click();
  await page.locator('[data-thread-details-card]').getByRole('button', { name: /^Changes/ }).click();
  await page.getByRole('button', { name: `Expand ${file}`, exact: true }).click();

  const editor = page.getByRole('textbox', { name: /^Comment on lines/ });
  const annotation = page.locator('[data-diff-comment-annotation]').filter({ has: editor });
  const saveComment = annotation.getByRole('button', { name: 'Comment', exact: true });
  const mic = annotation.getByRole('button', { name: 'Start voice input', exact: true });
  const finish = annotation.getByRole('button', { name: 'Finish voice input', exact: true });
  const openComment = async line => {
    await page.locator(`[data-column-number="${line}"]`).filter({ hasText: String(line) }).last().hover();
    await page.locator('[data-utility-button]').click();
    await editor.waitFor();
    await mic.waitFor();
  };
  await openComment(3);
  await editor.focus();
  await page.keyboard.press('Control+Shift+D');
  await finish.waitFor();
  await page.waitForFunction(() => window.__diffVoiceFrames > 0);
  await page.keyboard.press('Control+Shift+D');
  await page.waitForFunction(() => window.__diffVoiceTakes === 1);
  await saveComment.click();
  await annotation.getByRole('button', { name: 'Cancel', exact: true }).click();

  await openComment(2);
  await editor.fill('Scope: ');
  retiredTake.resolve(retiredText);
  const frames = await page.evaluate(() => window.__diffVoiceFrames);
  await mic.click();
  await finish.waitFor();
  await page.waitForFunction(previous => window.__diffVoiceFrames > previous, frames);
  await saveComment.click();
  await editor.waitFor({ state: 'hidden' });

  const composer = page.locator('[contenteditable=true]').first();
  await composer.press('End');
  await composer.pressSequentially('Review this change.');
  await page.getByRole('button', { name: 'Submit message', exact: true }).click();
  await page.waitForFunction(() => window.__diffVoicePromptAccepted);
  const sent = engine.requests.filter(({ method }) => method === 'session/prompt');
  assert.equal(sent.length, 1);
  const prompt = sent[0].params.contentBlocks.map(block => block.text ?? '').join('\n');
  assert.match(prompt, /\[Attached diff comment\]/);
  assert(prompt.includes(comment));
  assert(prompt.includes('return current'));
  assert(!prompt.includes(retiredText));
  const records = sent[0].params.promptPresentation.records;
  assert.equal(records.length, 1);
  assert.equal(records[0].kind, 'review-comment');
  assert.equal(records[0].filePath, file);
  assert.equal(records[0].text, comment);
  assert.match(records[0].rangeLabel, /2/);
  assert.equal(takes.length, 2);
  for (const take of takes) {
    assert.equal(take.serverUrl, serverUrl);
    const wav = Buffer.from(take.wavBase64, 'base64');
    assert.equal(wav.toString('ascii', 0, 4), 'RIFF');
    assert.equal(wav.toString('ascii', 8, 12), 'WAVE');
    assert.equal(wav.readUInt32LE(24), 16_000);
    assert(wav.subarray(44).some(sample => sample !== 0));
  }
  await page.reload();
  await page.getByRole('button', { name: /Review comment,.*calculation/ }).first().click();
  await page.getByText(comment, { exact: true }).waitFor();
  assert.deepEqual(errors, []);
  console.log('Keyboard voice mode, WAV capture, draft ownership and the saved diff attachment verified.');
} finally {
  retiredTake.resolve(retiredText);
  stopEvents?.();
  await browser?.close();
  if (renderer.listening) await new Promise(resolve => renderer.close(resolve));
  await rm(fixture, { recursive: true, force: true });
}
