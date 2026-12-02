import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import {
  codexAuthExpired,
  codexAuthRetryState,
  codexSetupLogicOverlay,
  codexSetupSectionOverlay,
  claimCodexAuthOpen,
} from '../src/t3-entry/codex-setup-auth.ts';

const now = Date.parse('2026-12-02T12:00:00.000Z');

test('synthetic auth lifecycle keeps cancel, expiry, retry, and active wait distinct', () => {
  const active = { phase: 'waiting', flowId: 'fixture-1', expiresAt: '2026-12-02T12:01:00Z' };
  assert.equal(codexAuthRetryState(active, now), null);
  assert.equal(codexAuthExpired(active, now), false);
  assert.equal(codexAuthRetryState({ phase: 'cancelled', flowId: 'fixture-2' }, now), 'cancelled');
  assert.equal(codexAuthRetryState({ phase: 'waiting', expiresAt: '2026-12-02T11:59:59Z' }, now), 'expired');
  assert.equal(codexAuthRetryState({ phase: 'failed', message: 'Authorization expired' }, now), 'expired');
  assert.equal(codexAuthRetryState({ phase: 'failed', message: 'Fixture failure' }, now), 'failed');
});

test('one local synthetic authorization flow opens once even after a repeated click', () => {
  const opened = new Set();
  const localPages = [];
  const open = (flowId, url) => {
    if (!claimCodexAuthOpen(opened, flowId)) return false;
    localPages.push(url);
    return true;
  };
  assert.equal(open('fixture-flow', 'http://127.0.0.1:4173/authorize?fixture=1'), true);
  assert.equal(open('fixture-flow', 'http://127.0.0.1:4173/authorize?fixture=1'), false);
  assert.deepEqual(localPages, ['http://127.0.0.1:4173/authorize?fixture=1']);
});

test('local Vite overlay opens each synthetic flow once and exposes explicit retry states', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/settings/CodexSetupSection.tsx', import.meta.url), 'utf8');
  const overlaid = codexSetupSectionOverlay(source, '/fixture/codex-setup-auth.ts');
  assert.match(overlaid, /Codex did not start a sign-in flow\. Try again\./);
  assert.match(overlaid, /if \(startedFlowId === null\)/);
  assert.doesNotMatch(overlaid, /if \(remoteWeb \|\| startedFlowId === null\)/);
  assert.match(overlaid, /Sign-in is already waiting in your browser\./);
  assert.match(overlaid, /claimCodexAuthOpen\(openedAuthFlows\.current, flowKey\)/);
  assert.doesNotMatch(overlaid, /if \(receivingCallback\.current === authorizationUrl\) \{\s*await ensureLocalApi\(\)\.shell\.openExternal/);
  assert.match(overlaid, /Sign-in expired\. Try again\./);
  assert.match(overlaid, /Sign-in cancelled\. Try again\./);
  assert.match(overlaid, /gt\("Retry sign-in"\)/);
  assert.match(overlaid, /setAuthNow/);
  assert.match(overlaid, /auth\?\.phase === "waiting" && !authExpired/);
  assert.match(overlaid, /if \(!completed\) openedAuthFlows\.current\.delete\(flowKey\)/);
  assert.doesNotMatch(overlaid, /T3 Code/);
  assert.match(overlaid, /Managed by Atelier/);
  assert.match(overlaid, /Selected by Atelier/);

  const logic = await readFile(new URL('../src/t3/base/web/components/settings/CodexSetupSection.logic.ts', import.meta.url), 'utf8');
  const logicOverlay = codexSetupLogicOverlay(logic, '/fixture/codex-setup-auth.ts');
  assert.match(logicOverlay, /if \(codexAuthExpired\(state\)\) return null;/);
});

test('packaged provider journey fixture covers visible recovery, access limits, and provider diagnostics', async () => {
  const fixture = await readFile(new URL('./codex-setup-auth.fixture.tsx', import.meta.url), 'utf8');
  const browser = await readFile(new URL('./codex-setup-auth.browser.mjs', import.meta.url), 'utf8');
  const kimi = await readFile(new URL('../../crates/hoh-harness-kimi/src/lib.rs', import.meta.url), 'utf8');
  const claude = await readFile(new URL('../../crates/hoh-harness-claude/src/harness.rs', import.meta.url), 'utf8');
  const composerOverlay = await readFile(new URL('../src/t3-entry/vite.ts', import.meta.url), 'utf8');
  assert.match(fixture, /Начать вход/);
  assert.match(fixture, /Открыть страницу входа/);
  assert.match(fixture, /Sign in to Kimi Code/);
  assert.match(fixture, /kimi login/);
  assert.match(fixture, /Could not refresh Kimi Code's model catalog/);
  assert.match(fixture, /last known choices are shown as stale/);
  assert.match(fixture, /Claude Code's skill list could not be loaded/);
  assert.match(fixture, /Команда \/review остаётся доступной/);
  assert.match(fixture, /Full access в композере.*Kimi Code/);
  assert.match(fixture, /Full access в композере.*Pi Agent/);
  assert.ok(kimi.includes("Could not refresh Kimi Code's model catalog. The last known choices are shown as stale; retry the provider check or choose Kimi Code default before starting a session."));
  assert.ok(claude.includes("Claude Code's skill list could not be loaded. Slash commands are still available. Retry the workspace check to refresh skills."));
  assert.ok(composerOverlay.includes('Pi and Kimi require explicit Full access'));
  assert.ok(browser.includes('assert.doesNotMatch(pageText'));
  assert.ok(browser.includes('restart HoH'));
});
