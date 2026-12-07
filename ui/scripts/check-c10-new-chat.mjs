// Replay Claude stream notifications captured from the real engine before the final answer.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { FakeEngine } from '../tests/chat/fake-engine.mjs';
const UI = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const DIST = join(UI, 'dist');
const ORIGIN = 'http://hoh-align.test';
const TYPES = { '.js':'text/javascript', '.css':'text/css', '.html':'text/html', '.png':'image/png', '.svg':'image/svg+xml', '.woff2':'font/woff2', '.woff':'font/woff', '.json':'application/json', '.wasm':'application/wasm' };
const CLAUDE = { installed:true, version:'2.1.0', auth:'authenticated', models:[{ id:'opus', displayName:'Claude Opus', isDefault:true }] };
const CHAT = { id:'c7-real', title:'U2a stream' };
const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==';
function storage(grouped) {
  const at = Date.now() - 60_000;
  return {
    't3code:theme': 'hoh', 't3code:theme-appearance-mode': 'dark', chat_thread_sidebar_open: 'true',
    'hoh-home.group-agents-by-project.v1': String(grouped),
    'hoh-host.projects.v1': JSON.stringify({
      version: 1, defaultFolder: '/work/no-project',
      projects: [
        { id: 'project-alpha', title: 'Alexandrie', workspaceRoot: '/work/alexandrie', createdAt: at, updatedAt: at, pinnedAt: null, archivedAt: null },
        { id: 'project-beta', title: 'Harness over Harness', workspaceRoot: '/work/hoh', createdAt: at, updatedAt: at, pinnedAt: null, archivedAt: null },
        { id: 'project-gamma', title: 'Archive', workspaceRoot: '/work/archive', createdAt: at, updatedAt: at, pinnedAt: null, archivedAt: null },
      ],
      threads: { 'alpha-1': 'project-alpha', 'alpha-2': 'project-alpha', 'alpha-done': 'project-alpha', 'beta-1': 'project-beta', 'scratch-1': 'hoh-project', 'gamma-done': 'project-gamma' },
      homeDispositions: { 'alpha-done': { turnOrdinal: 1, state: 'done' }, 'gamma-done': { turnOrdinal: 1, state: 'waiting', stopped: true } },
    }),
  };
}

function conversationStorage() {
  const stored = storage(false);
  const projects = JSON.parse(stored['hoh-host.projects.v1']);
  projects.threads[CHAT.id] = 'project-alpha';
  // The engine default can be the same folder the person explicitly added as a project.
  projects.defaultFolder = '/work/alexandrie';
  stored['hoh-host.projects.v1'] = JSON.stringify(projects);
  return stored;
}

async function open(browser, engine, width, height, path = '/', stored = {}) {
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 1, locale: 'en-US', reducedMotion: 'reduce', colorScheme: 'dark' });
  const page = await context.newPage();
  page.setDefaultTimeout(30_000);
  const problems = [];
  page.on('pageerror', error => problems.push(`pageerror: ${error.message}`));
  page.on('console', message => { if (message.type() === 'error') problems.push(`console: ${message.text().slice(0, 240)}`); });
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== ORIGIN) { problems.push(`remote: ${url.href}`); return route.abort(); }
    const file = extname(url.pathname) ? url.pathname : '/index.html';
    try { return await route.fulfill({ body: await readFile(join(DIST, file)), contentType: TYPES[extname(file)] ?? 'application/octet-stream' }); }
    catch { return route.fulfill({ status: 404, body: '' }); }
  });
  await page.exposeBinding('__hohT3Request', (_, method, params) => engine.request(method, params).catch(error => ({ __hohError: String(error?.message ?? error) })));
  if (engine.readImageAsset) await page.exposeBinding('__hohT3ReadImageAsset', (_, input) => engine.readImageAsset(input));
  await page.addInitScript(({ stored, canReadImage }) => {
    for (const [key, value] of Object.entries(stored)) localStorage.setItem(key, value);
    window.__HOH_T3_TEST_REQUESTS__ = [];
    const listeners = new Set();
    window.__hohT3Notify = notification => { for (const listener of listeners) listener(notification); };
    window.__HOH_T3_TEST_ENGINE__ = {
      ...(canReadImage ? { readImageAsset: input => window.__hohT3ReadImageAsset(input) } : {}),
      request: async (method, params) => { const result = await window.__hohT3Request(method, params); if (result?.__hohError) throw new Error(result.__hohError); return result; },
      subscribe: async listener => { listeners.add(listener); return () => listeners.delete(listener); },
      subscribeStatus: async listener => { setTimeout(() => listener({ state: 'ready' }), 0); return () => {}; },
      subscribeQuestions: async () => () => {}, answerQuestion: async () => {}, decideApproval: async () => {},
    };
  }, { stored, canReadImage: Boolean(engine.readImageAsset) });
  const off = engine.subscribe(notification => { page.evaluate(value => window.__hohT3Notify?.(value), notification).catch(() => {}); });
  await page.goto(ORIGIN + path);
  return { context, page, problems, off };
}




const browser = await chromium.launch({ executablePath: '/usr/bin/google-chrome', headless: true, args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking'] });
try {
  for (const [path, trigger] of [
    [`/hoh-local/${CHAT.id}`, 'button'], ['/', 'enter'], ['/', 'Settings'], ['/', 'Usage'],
    ['/', 'Plugins'], [`/hoh-local/${CHAT.id}`, 'folder-failure'],
    [`/hoh-local/${CHAT.id}`, 'prompt-failure'],
    ['/', 'prompt-timeout'], ['/', 'follow-up-failure'],
  ]) {
    const engine = new FakeEngine(); engine.access = 'confirm'; engine.claude = CLAUDE;
    const homeDraft = ['enter', 'prompt-timeout', 'follow-up-failure'].includes(trigger);
    const delayedLaunch = ['button', 'enter', 'follow-up-failure'].includes(trigger);
    const failureMethod = trigger === 'folder-failure'
      ? 'session/working-directory/set'
      : ['prompt-failure', 'prompt-timeout', 'follow-up-failure'].includes(trigger)
        ? 'session/prompt'
        : null;
    const launchError = trigger === 'folder-failure'
      ? 'The selected project folder is unavailable.'
      : trigger === 'prompt-timeout'
        ? 'Message may not have been sent. Check the original chat before sending again.'
        : 'The assistant refused the first prompt.';
    let releaseLaunch;
    const launchGate = new Promise(resolve => { releaseLaunch = resolve; });
    if (failureMethod || delayedLaunch) {
      const request = engine.request.bind(engine);
      engine.request = async (method, params) => {
        if (method === failureMethod && params.sessionId !== CHAT.id) {
          engine.requests.push({ method, params });
          if (delayedLaunch) await launchGate;
          if (trigger === 'prompt-timeout') {
            throw new Error(JSON.stringify({ code: 'request-timeout', message: 'No engine reply.' }));
          }
          throw new Error(launchError);
        }
        const reply = await request(method, params);
        if (delayedLaunch && method === 'session/prompt' && params.sessionId !== CHAT.id) {
          await launchGate;
        }
        return reply;
      };
    }
    const session = engine.open(CHAT.id, CHAT.title);
    engine.append(session, 'user/message', { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'hello' }] });
    engine.append(session, 'turn/start', { turn: 1 });
    engine.append(session, 'assistant/message', { message: { id: 'a', content: [{ type: 'text', text: 'done' }] } });
    engine.append(session, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    const { page, context, off, problems } = await open(browser, engine, 1200, 900, path, conversationStorage());
    try {
      await page.waitForTimeout(1500);
      if (!homeDraft) {
        const newChat = page.locator('[data-sidebar="menu-button"]').filter({ hasText: 'New chat' }).first();
        await newChat.waitFor(); await newChat.click();
      }
      await page.waitForURL('**/draft/*');
      await page.waitForTimeout(400);
      assert.equal(await page.locator('[data-hoh-home-body]:visible').count(), Number(homeDraft));
      assert.equal(await page.getByRole('dialog').filter({ hasText: 'New chat in' }).count(), 0);

      const editor = page.getByRole('textbox').last();
      const submit = page.getByRole('button', { name: 'Submit message', exact: true });
      const home = page.locator('[data-hoh-home-body]:visible');
      const card = home.locator(`.hoh-card:not([data-thread-id="${CHAT.id}"]) .hoh-card__open`);
      const draftUrl = page.url();
      const draftId = new URL(draftUrl).pathname.split('/').at(-1);
      await page.waitForFunction(id =>
        JSON.parse(localStorage.getItem('t3code:composer-drafts:v1'))?.state.draftThreadsByThreadKey[id], draftId);
      const freshDraft = url => url.pathname.startsWith('/draft/') && url.href !== draftUrl;
      const threadId = await page.evaluate(id =>
        JSON.parse(localStorage.getItem('t3code:composer-drafts:v1')).state.draftThreadsByThreadKey[id].threadId, draftId);
      const waitForLaunchShell = () =>
        page.locator(`[data-thread-item="hoh-local:${threadId}"]`).first().waitFor({ state: 'attached' });
      const openedConversations = [];
      page.on('framenavigated', frame => {
        if (frame === page.mainFrame() && new URL(frame.url()).pathname.startsWith('/hoh-local/')) {
          openedConversations.push(frame.url());
        }
      });
      const attachment = {
        name: 'attachment.png', mimeType: 'image/png', buffer: Buffer.from(PNG, 'base64'),
      };
      if (failureMethod) {
        const prompt = 'Keep this draft when the first launch fails';
        await editor.fill(prompt);
        await page.locator('input[type="file"][multiple]').setInputFiles(attachment);
        await submit.click();
        if (trigger === 'follow-up-failure') {
          await waitForLaunchShell();
          await editor.fill('Keep this separate follow-up');
          await page.getByRole('button', { name: 'Remove attachment.png', exact: true })
            .waitFor({ state: 'hidden' });
          releaseLaunch();
          const recover = page.getByRole('button', { name: 'Open draft', exact: true });
          await recover.waitFor();
          assert.equal(page.url(), draftUrl);
          assert.equal((await editor.innerText()).trim(), 'Keep this separate follow-up');
          await recover.click();
          await page.waitForURL(freshDraft);
          await page.getByRole('button', { name: 'Remove attachment.png', exact: true }).waitFor();
          assert.equal((await editor.innerText()).split('\n', 1)[0].trim(), prompt);
          assert.equal(engine.requests.filter(({ method }) => method === 'session/prompt').length, 1);
          assert.deepEqual(openedConversations, []);
          assert.deepEqual(problems, []);
          continue;
        }
        const banner = page.locator('.chat-banner-lane').getByText(launchError, { exact: true });
        await banner.waitFor();
        const failedRequests = engine.requests.filter(({ method, params }) =>
          method === failureMethod && params.sessionId !== CHAT.id);
        assert.equal(failedRequests.length, 1, 'the rejected launch is attempted once');
        const { sessionId } = failedRequests[0].params;
        await page.waitForFunction(({ draftId, sessionId }) => {
          const draft = JSON.parse(localStorage.getItem('t3code:composer-drafts:v1'))
            ?.state.draftThreadsByThreadKey[draftId];
          return draft && draft.threadId !== sessionId;
        }, { draftId, sessionId });
        if (failureMethod === 'session/prompt') {
          assert(engine.sessions.has(sessionId), 'the prompt was rejected after chat creation');
          await page.locator(`[data-thread-item="hoh-local:${sessionId}"]`).first().waitFor({ state: 'attached' });
        } else {
          assert(!engine.requests.some(({ method }) => method === 'session/prompt'));
        }
        assert.equal(page.url(), draftUrl, 'a failed launch must stay on the original draft');
        assert.equal((await editor.innerText()).split('\n', 1)[0].trim(), prompt);
        await page.getByRole('button', { name: 'Remove attachment.png', exact: true }).waitFor();
        assert(await banner.isVisible());
        assert.deepEqual(openedConversations, []);
        if (failureMethod === 'session/prompt') {
          if (trigger === 'prompt-timeout') {
            engine.answer(engine.sessions.get(sessionId), failedRequests[0].params.messageId, prompt);
          }
          await page.getByRole('button', { name: 'Check original chat', exact: true }).click();
          await page.waitForURL(`**/hoh-local/${sessionId}`);
          if (trigger === 'prompt-timeout') {
            await page.getByText(`Ответ на: ${prompt}`, { exact: true }).waitFor();
            assert.equal(engine.requests.filter(({ method }) => method === 'session/prompt').length, 1);
          }
        }
        assert.deepEqual(problems, []);
        console.log(`${trigger}: a failed first launch keeps the draft text and attachment`);
        continue;
      }

      if (['Settings', 'Usage', 'Plugins'].includes(trigger)) {
        await page.evaluate(() => {
          const xhr = XMLHttpRequest.prototype;
          const send = xhr.send;
          xhr.send = function (body) {
            if (!(body instanceof Blob) || body.type !== 'image/png') return send.call(this, body);
            xhr.send = send;
            window.__releaseAttachmentUpload = () => send.call(this, body);
          };
        });
        await editor.fill('Send this image in the background');
        await page.locator('input[type="file"][multiple]').setInputFiles(attachment);
        await page.waitForFunction(() => typeof window.__releaseAttachmentUpload === 'function');
        await submit.click();
        await page.getByRole('button', { name: trigger, exact: true }).click();
        const overlay = trigger === 'Plugins'
          ? page.locator('[data-hoh-page="plugins"]')
          : page.getByRole('dialog', { name: trigger, exact: true });
        await overlay.waitFor();
        const overlayUrl = page.url();
        await page.evaluate(() => window.__releaseAttachmentUpload());
        if (trigger === 'Plugins') {
          await page.waitForURL(freshDraft);
          assert(await overlay.isVisible(), 'Plugins stays open over the fresh draft');
        } else {
          await page.waitForFunction(id => {
            const drafts = JSON.parse(localStorage.getItem('t3code:composer-drafts:v1'))
              ?.state.draftThreadsByThreadKey;
            return drafts && !Object.hasOwn(drafts, id) && Object.keys(drafts).length > 0;
          }, draftId);
          assert(await overlay.isVisible());
          assert.equal(page.url(), overlayUrl, `${trigger} keeps its route during launch`);
          await overlay.getByRole('button', { name: 'Close', exact: true }).click();
          await overlay.waitFor({ state: 'hidden' });
          await page.waitForURL(freshDraft);
          await card.waitFor();
          assert.equal((await editor.innerText()).trim(), '');
        }
        assert(engine.requests.some(({ method, params }) =>
          method === 'session/prompt' && params.contentBlocks.some(block => block.type === 'image')));
        assert.deepEqual(openedConversations, [], 'Finishing or dismissing an overlay must not open the chat');
        assert.deepEqual(problems, []);
        console.log(`${trigger} stays open during the first launch and leaves a fresh draft underneath`);
        continue;
      }

      const prompt = 'Keep this conversation on the home screen';
      await editor.fill(prompt);
      if (trigger === 'enter') {
        await editor.press('Enter');
      } else {
        await submit.click();
      }
      await waitForLaunchShell();
      assert.equal(page.url(), draftUrl, 'The launch reply is still pending');
      assert.equal(await home.count(), Number(homeDraft), 'The draft keeps its original layout while launching');
      if (homeDraft) await card.waitFor();
      releaseLaunch();
      await page.waitForURL(freshDraft);
      await home.waitFor();
      await card.waitFor();
      assert.deepEqual(openedConversations, [], 'Sending a new chat must not open it');
      assert.equal((await editor.innerText()).trim(), '');

      await card.click();
      await page.getByRole('dialog').getByText(`Ответ на: ${prompt}`, { exact: true }).waitFor();
      assert.deepEqual(problems, []);
      console.log(`${path}: new chat sends in the background and opens from its home card`);
    } catch (error) {
      const requests = engine.requests.filter(({ method }) => /prompt|working-directory|executor\/(select|.*set)/.test(method));
      throw new Error(`${error.message}\n${await page.locator('body').innerText()}\n${JSON.stringify(requests)}`, { cause: error });
    } finally { releaseLaunch(); off(); await context.close(); }
  }
} finally { await browser.close(); }
