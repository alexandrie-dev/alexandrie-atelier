import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import test from 'node:test';

const markup = readFileSync(process.env.ATELIER_TEST_LAYOUT ?? new URL(
  '../../apps/hoh-desktop/src/html_preview/layout.html',
  import.meta.url,
), 'utf8');
const script = markup.match(/<script>([\s\S]+)<\/script>/)[1];

test('a viewport-height document settles when the host follows its size reports', () => {
  const handlers = new Map();
  const reports = [];
  let observe;
  let contentHeight = () => window.innerHeight + 40;
  const window = {
    innerWidth: 720,
    innerHeight: 400,
    parent: { postMessage: message => reports.push(message.params.height) },
    addEventListener: (name, handler) => handlers.set(name, handler),
  };
  const document = {
    documentElement: {
      get scrollHeight() { return Math.max(window.innerHeight, contentHeight()); },
      get clientHeight() { return window.innerHeight; },
      getBoundingClientRect: () => ({ height: contentHeight() }),
    },
    body: {},
    currentScript: { remove() {} },
    createElement: () => ({}),
    head: { prepend() {} },
  };
  class ResizeObserver {
    constructor(callback) { observe = callback; }
    observe() {}
  }
  runInNewContext(script, { window, document, ResizeObserver });

  for (let step = 0; step < 10; step++) {
    window.innerHeight = reports.at(-1);
    handlers.get('resize')();
    observe();
  }
  assert.deepEqual(reports, [440, 480, 520]);

  // A later intrinsic layout change can still resize the frame.
  contentHeight = () => 270;
  observe();
  assert.equal(reports.at(-1), 270);
});
