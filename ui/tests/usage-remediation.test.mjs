import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

import { localSettingsSaveFailureOverlay } from '../src/t3-entry/local-settings-save-overlay.ts';
import {
  tryOpenExternal,
  usageDateTimeFormat,
  usageLimitCheckExecutors,
  visibleUsageExecutors,
} from '../src/t3-entry/hoh-screens/usage.logic.ts';

const root = new URL('../src/t3/', import.meta.url);

test('07-02 shows a persistent local-save failure and retries the current settings', async () => {
  const source = await readFile(new URL('base/web/hooks/useSettings.ts', root), 'utf8');
  const overlay = localSettingsSaveFailureOverlay(source);

  assert.match(overlay, /This device setting is still shown but was not saved\. Try again\./);
  assert.match(overlay, /timeout: 0/);
  assert.match(overlay, /children: m\(msg\("Retry"\)\)/);
  assert.match(overlay, /onClick: \(\) => void persistClientSettingsPatch\(\{\}, persist\)/);
  assert.match(overlay, /await persist\(getClientSettingsSnapshot\(\)\);\s*toastManager\.close\("atelier-client-settings-save-failed"\)/);
  assert.equal((overlay.match(/CLIENT_SETTINGS_PERSISTENCE_ERROR_SCOPE} persist failed/g) ?? []).length, 1);
  assert.throws(() => localSettingsSaveFailureOverlay('unrecognized source'), /missing local settings persistence failure handler/);
});

test('07-04 uses the Atelier language and 12/24 hour setting for Kimi quota dates', async () => {
  const formatter = usageDateTimeFormat('ru-RU', '24-hour');
  const formatted = formatter.format(new Date('2026-03-05T17:08:00Z'));
  assert.match(formatted, /мар/i);
  assert.doesNotMatch(formatted, /AM|PM/i);

  const twelveHour = usageDateTimeFormat('en-US', '12-hour');
  assert.match(twelveHour.format(new Date('2026-03-05T17:08:00Z')), /PM/);

  const page = await readFile(new URL('../src/t3-entry/hoh-screens/UsagePage.tsx', import.meta.url), 'utf8');
  assert.match(page, /Проверяем лимиты аккаунта/);
  assert.match(page, /Последняя успешная проверка/);
  assert.match(page, /За неделю/);
});

test('07-06 initial load, filter changes, and retry request only visible providers', async () => {
  const requested = [];
  const requestVisible = hidden => {
    requested.push(...usageLimitCheckExecutors(visibleUsageExecutors(hidden)));
  };

  requestVisible(new Set(['codex', 'claude']));
  assert.deepEqual(requested, ['kimi']);
  requested.length = 0;
  requestVisible(new Set(['codex', 'kimi']));
  assert.deepEqual(requested, ['claude']);
  requested.length = 0;
  requestVisible(new Set(['codex', 'kimi'])); // visible-provider retry
  assert.deepEqual(requested, ['claude']);
  assert.deepEqual(visibleUsageExecutors(new Set(['codex', 'claude', 'kimi', 'pi'])), []);

  const page = await readFile(new URL('../src/t3-entry/hoh-screens/UsagePage.tsx', import.meta.url), 'utf8');
  assert.match(page, /to="\/settings\/providers" search=\{\{ environmentId: codexSetup\.environmentId, instanceId: codexSetup\.provider\.instanceId \}\}/);
  assert.deepEqual([...page.matchAll(/\{ executor: '(codex|claude|kimi|pi)', driver:/g)].map(([, provider]) => provider), ['codex', 'claude', 'kimi', 'pi']);
  assert.match(page, /usageLimitCheckExecutors/);
  assert.match(page, /Account limits are unavailable for Pi/);
});

test('07-07 exposes failure and its retry action can succeed without an external request', async () => {
  let attempts = 0;
  const syntheticOpen = async () => {
    attempts += 1;
    if (attempts === 1) throw new Error('synthetic shell failure');
  };

  assert.equal(await tryOpenExternal(syntheticOpen), false);
  assert.equal(await tryOpenExternal(syntheticOpen), true);
  assert.equal(attempts, 2);

  const button = await readFile(new URL('../src/t3-entry/hoh-screens/KimiUsageButton.tsx', import.meta.url), 'utf8');
  assert.match(button, /Не удалось открыть страницу лимитов Kimi/);
  assert.match(button, /Повторить открытие лимитов Kimi/);
});
