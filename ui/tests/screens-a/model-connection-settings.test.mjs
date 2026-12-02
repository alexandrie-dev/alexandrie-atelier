import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness } from './component-harness.mjs';

const root = resolve(import.meta.dirname, '../..');

test('Model Connections checks and saves the official route with its isolated synthetic key', async () => {
  const calls = [];
  const harness = componentHarness(
    resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
    'ModelConnectionSettings',
    {
      '@tauri-apps/api/core': {
        invoke: async (_command, { method, params }) => {
          calls.push({ method, params });
          if (method === 'hoh/settings/get') return { model: { baseUrl: 'http://127.0.0.1:8080/v1', model: 'local' } };
          if (method === 'app/model-route/get') return { provider: 'openai-compatible', model: 'local' };
          if (method === 'hoh/model/probe') return { ok: true, latencyMs: 3, toolCalls: false, models: [], modelListed: true };
          return method === 'app/model-route/save' ? { ...params, restarting: true } : {};
        },
      },
      '~/components/ui/button': { Button: 'button' },
      '~/components/ui/input': { Input: 'input' },
      '~/components/ui/select': {
        Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
      },
    },
  );
  await harness.settle();

  const password = () => harness.nodes().find(node => node.type === 'input' && node.props.type === 'password');
  password().props.onChange({ target: { value: 'sk-synthetic-openai' } });
  await harness.settle();
  const selector = harness.nodes().find(node => node.type === 'select');
  selector.props.onValueChange('deepseek-official');
  await harness.settle();
  assert.equal(password().props.value, '', 'switching provider clears a key entered for the compatible server');
  password().props.onChange({ target: { value: 'sk-synthetic-deepseek' } });
  await harness.settle();

  await harness.click('Check and connect');

  const probe = calls.find(call => call.method === 'hoh/model/probe');
  assert.equal(JSON.stringify(probe.params), JSON.stringify({
    baseUrl: 'https://api.deepseek.com/anthropic',
    model: 'deepseek-flash',
    apiKey: 'sk-synthetic-deepseek',
  }));
  assert.ok(calls.some(call => call.method === 'hoh/model/key/set' && call.params.baseUrl === 'https://api.deepseek.com/anthropic' && call.params.apiKey === 'sk-synthetic-deepseek'));
  assert.ok(calls.some(call => call.method === 'app/model-route/save' && call.params.provider === 'deepseek-official'));
  assert.equal(calls.some(call => call.method === 'hoh/settings/set'), false, 'route changes are not published to the running engine before the durable save');
  assert.equal(calls.some(call => call.method === 'hoh/model/probe' && call.params.apiKey === 'sk-synthetic-openai'), false);
  harness.unmount();
});

test('Model Connections checks and saves a synthetic local server in one action', async () => {
  const calls = [];
  const harness = componentHarness(
    resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
    'ModelConnectionSettings',
    {
      '@tauri-apps/api/core': {
        invoke: async (_command, { method, params }) => {
          calls.push({ method, params });
          if (method === 'hoh/settings/get') return { model: { baseUrl: 'http://127.0.0.1:8080/v1', model: 'local' } };
          if (method === 'app/model-route/get') return { provider: 'openai-compatible', model: 'local' };
          if (method === 'hoh/model/probe') return { ok: true, latencyMs: 4, toolCalls: true, models: ['local'], modelListed: true };
          return method === 'app/model-route/save' ? { ...params, restarting: true } : {};
        },
      },
      '~/components/ui/button': { Button: 'button' },
      '~/components/ui/input': { Input: 'input' },
      '~/components/ui/select': {
        Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
      },
    },
  );
  await harness.settle();
  await harness.click('Check and connect');
  assert.equal(calls.filter(call => call.method === 'hoh/model/probe').length, 1);
  assert.equal(calls.filter(call => call.method === 'app/model-route/save').length, 1);
  assert.equal(calls.some(call => call.method === 'hoh/model/key/set'), false);
  assert.match(harness.text(), /Model connection saved/);
  harness.unmount();
});

test('an expired synthetic DeepSeek key cannot replace the saved connection', async () => {
  const calls = [];
  const harness = componentHarness(
    resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
    'ModelConnectionSettings',
    {
      '@tauri-apps/api/core': {
        invoke: async (_command, { method, params }) => {
          calls.push({ method, params });
          if (method === 'hoh/settings/get') return { model: { baseUrl: 'http://127.0.0.1:8080/v1', model: 'previous-local' } };
          if (method === 'app/model-route/get') return { provider: 'openai-compatible', model: 'previous-local' };
          if (method === 'hoh/model/probe') return {
            ok: false, latencyMs: 1, toolCalls: false, models: [],
            error: { code: 'AUTH', message: 'Synthetic 401: expired key.' },
          };
          return {};
        },
      },
      '~/components/ui/button': { Button: 'button' },
      '~/components/ui/input': { Input: 'input' },
      '~/components/ui/select': {
        Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
      },
    },
  );
  await harness.settle();
  const selector = harness.nodes().find(node => node.type === 'select');
  selector.props.onValueChange('deepseek-official');
  await harness.settle();
  const password = harness.nodes().find(node => node.type === 'input' && node.props.type === 'password');
  password.props.onChange({ target: { value: 'sk-synthetic-expired' } });
  await harness.settle();
  await harness.click('Check and connect');
  assert.match(harness.text(), /Correct the API key, then check again/);
  assert.equal(calls.some(call => call.method === 'app/model-route/save'), false, 'a rejected key leaves the previous route untouched');
  assert.equal(calls.some(call => call.method === 'hoh/model/key/set'), false, 'a rejected key is never persisted');
  assert.equal(harness.button('Save settings anyway'), undefined, 'authentication refusal is not an allowed partial save');
  harness.unmount();
});

test('a durable route-save refusal leaves the prior model settings published', async () => {
  const calls = [];
  let published = { provider: 'openai-compatible', model: 'previous-local' };
  const harness = componentHarness(
    resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
    'ModelConnectionSettings',
    {
      '@tauri-apps/api/core': {
        invoke: async (_command, { method, params }) => {
          calls.push({ method, params });
          if (method === 'hoh/settings/get') return { model: { baseUrl: 'http://127.0.0.1:8080/v1', model: published.model } };
          if (method === 'app/model-route/get') return published;
          if (method === 'hoh/model/probe') return { ok: true, latencyMs: 2, toolCalls: true, models: ['local'], modelListed: true };
          if (method === 'app/model-route/save') throw new Error('Synthetic durable write refusal.');
          if (method === 'hoh/settings/set') published = params.model;
          return {};
        },
      },
      '~/components/ui/button': { Button: 'button' },
      '~/components/ui/input': { Input: 'input' },
      '~/components/ui/select': {
        Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
      },
    },
  );
  await harness.settle();
  const modelInput = harness.nodes().find(node => node.type === 'input' && node.props.type !== 'password');
  modelInput.props.onChange({ target: { value: 'replacement-model' } });
  await harness.settle();
  await harness.click('Check and connect');
  await harness.settle();
  assert.match(harness.text(), /connection passed, but its settings could not be saved/i);
  assert.deepEqual(published, { provider: 'openai-compatible', model: 'previous-local' });
  assert.equal(calls.some(call => call.method === 'hoh/settings/set'), false);
  assert.equal(calls.filter(call => call.method === 'app/model-route/save').length, 1);
  harness.unmount();
});

test('Model Connections hides probe cancellation once the durable save starts', async () => {
  let finishSave;
  const harness = componentHarness(
    resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
    'ModelConnectionSettings',
    {
      '@tauri-apps/api/core': {
        invoke: async (_command, { method }) => {
          if (method === 'hoh/settings/get') return { model: { baseUrl: 'http://127.0.0.1:8080/v1', model: 'local' } };
          if (method === 'app/model-route/get') return { provider: 'openai-compatible', model: 'local' };
          if (method === 'hoh/model/probe') return { ok: true, latencyMs: 120, toolCalls: true, models: ['local'], modelListed: true };
          if (method === 'app/model-route/save') return new Promise(resolveSave => { finishSave = resolveSave; });
          return {};
        },
      },
      '~/components/ui/button': { Button: 'button' },
      '~/components/ui/input': { Input: 'input' },
      '~/components/ui/select': {
        Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
      },
    },
  );
  await harness.settle();
  const connecting = harness.click('Check and connect');
  await harness.settle();
  assert.equal(harness.button('Stop waiting'), undefined, 'cancellation is hidden while settings are being written');
  assert.equal(harness.button('Check and connect').props.disabled, true);
  assert.match(harness.text(), /Saving the model connection/);
  finishSave({ provider: 'openai-compatible', model: 'local', restarting: true });
  await connecting;
  await harness.settle();
  assert.match(harness.text(), /Model connection saved/);
  harness.unmount();
});

test('Model Connections remains responsive while checking and ignores a stopped probe', async () => {
  let finishProbe;
  const harness = componentHarness(
    resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
    'ModelConnectionSettings',
    {
      '@tauri-apps/api/core': {
        invoke: async (_command, { method }) => {
          if (method === 'hoh/settings/get') return { model: { baseUrl: 'http://127.0.0.1:8080/v1', model: 'local' } };
          if (method === 'app/model-route/get') return { provider: 'openai-compatible', model: 'local' };
          if (method === 'hoh/model/probe') return new Promise(resolveProbe => { finishProbe = resolveProbe; });
          return {};
        },
      },
      '~/components/ui/button': { Button: 'button' },
      '~/components/ui/input': { Input: 'input' },
      '~/components/ui/select': {
        Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
      },
    },
  );
  await harness.settle();
  const checking = harness.click('Check and connect');
  await harness.settle();
  assert.match(harness.text(), /Checking…/);
  assert.ok(harness.button('Stop waiting'));
  await harness.click('Stop waiting');
  assert.match(harness.text(), /Stopped waiting for the probe/);
  assert.equal(harness.button('Check and connect').props.disabled, false);
  finishProbe({ ok: true, latencyMs: 120_000, toolCalls: true, models: ['local'], modelListed: true });
  await checking;
  assert.equal(harness.button('Save settings anyway'), undefined);
  assert.equal(harness.text().includes('Model connection saved'), false);
  harness.unmount();
});

test('Model Connections lets an explicit failed check save a route for repair', async () => {
  const calls = [];
  const harness = componentHarness(
    resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
    'ModelConnectionSettings',
    {
      '@tauri-apps/api/core': {
        invoke: async (_command, { method, params }) => {
          calls.push({ method, params });
          if (method === 'hoh/settings/get') throw new Error('engine unavailable');
          if (method === 'app/model-route/get') return { provider: 'deepseek-official', model: 'deepseek-flash' };
          if (method === 'hoh/model/probe') return { ok: false, latencyMs: 0, toolCalls: false, models: [], error: { code: 'MISSING_CREDENTIAL', message: 'Add a DeepSeek API key.' } };
          return { ...params, restarting: true };
        },
      },
      '~/components/ui/button': { Button: 'button' },
      '~/components/ui/input': { Input: 'input' },
      '~/components/ui/select': {
        Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
      },
    },
  );
  await harness.settle();
  await harness.click('Check and connect');
  assert.ok(harness.button('Save settings anyway'));
  await harness.click('Save settings anyway');
  assert.ok(calls.some(call => call.method === 'app/model-route/save' && call.params.provider === 'deepseek-official'));
  assert.ok(calls.some(call => call.method === 'app/model-route/save' && call.params.baseUrl === 'https://api.deepseek.com/anthropic'));
  harness.unmount();
});

test('Model Connections shows actionable diagnostics for official-provider check failures', async () => {
  const cases = [
    ['MISSING_CREDENTIAL', 'Add your DeepSeek API key'],
    ['AUTH', 'The server rejected the key'],
    ['TRANSPORT', 'The server could not be reached'],
    ['UNKNOWN_MODEL', 'DeepSeek rejected this model on the Messages endpoint'],
  ];
  for (const [code, expected] of cases) {
    const harness = componentHarness(
      resolve(root, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'),
      'ModelConnectionSettings',
      {
        '@tauri-apps/api/core': {
          invoke: async (_command, { method }) => {
            if (method === 'hoh/settings/get') return { model: { baseUrl: 'https://api.deepseek.com/anthropic', model: 'deepseek-flash' } };
            if (method === 'app/model-route/get') return { provider: 'deepseek-official', model: 'deepseek-flash' };
            if (method === 'hoh/model/probe') return {
              ok: false, latencyMs: 1, toolCalls: false, models: [],
              error: { code, message: 'Synthetic fixture diagnostic.' },
            };
            return {};
          },
        },
        '~/components/ui/button': { Button: 'button' },
        '~/components/ui/input': { Input: 'input' },
        '~/components/ui/select': {
          Select: 'select', SelectItem: 'option', SelectPopup: 'div', SelectTrigger: 'div', SelectValue: 'span',
        },
      },
    );
    await harness.settle();
    await harness.click('Check and connect');
    assert.match(harness.text(), new RegExp(expected));
    assert.ok(harness.nodes().some(node => node.props.role === 'alert'), `${code} should be announced as an alert`);
    if (code === 'AUTH') assert.equal(harness.button('Save settings anyway'), undefined);
    else assert.ok(harness.button('Save settings anyway'), `${code} should leave the route repairable`);
    harness.unmount();
  }
});
