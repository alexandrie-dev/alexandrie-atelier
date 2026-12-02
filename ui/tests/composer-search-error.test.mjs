import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness } from './screens-a/component-harness.mjs';

const ui = resolve(import.meta.dirname, '../src');

test('@ search failure shows its reason and one retry action in the menu', async () => {
  let retries = 0;
  const h = componentHarness(resolve(ui, 't3-entry/hoh-screens/ComposerSearchFailure.tsx'), 'ComposerSearchFailure', {
    'gt-react': { useGT: () => (message, values) => message.replace('{reason}', values?.reason ?? '') },
  }, { error: new Error('Workspace permission was denied'), onRetry: () => { retries++; } });

  assert.match(h.text(), /Could not search files. Workspace permission was denied/);
  assert.equal(h.nodes().filter(node => node.type === 'button').length, 1);
  await h.click('Retry search');
  assert.equal(retries, 1);
});
