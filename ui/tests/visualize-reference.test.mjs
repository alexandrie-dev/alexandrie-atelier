import assert from 'node:assert/strict';
import test from 'node:test';
import remarkParse from 'remark-parse';
import { unified } from 'unified';
import { remarkVisualizeReference, VISUALIZE_REFERENCE_START } from '../src/t3-entry/preview/visualize-reference.ts';

const parser = unified().use(remarkParse).use(remarkVisualizeReference);
const reference = (path, title) => VISUALIZE_REFERENCE_START + JSON.stringify({ path, title }) + '\uE201';

function parse(source) {
  return parser.runSync(parser.parse(source), source);
}

test('a standalone visualization becomes an HTML preview link', () => {
  const source = reference('/workspace/chat/my report#2.html', 'Findings') + '\n\nSummary.';
  const [visual, summary] = parse(source).children;
  assert.deepEqual(visual.children, [{
    type: 'link',
    title: 'hoh-preview',
    url: '/workspace/chat/my%20report%232.html',
    children: [{ type: 'text', value: 'Findings' }],
  }]);
  assert.equal(summary.children[0].value, 'Summary.');
});

test('nonlocal and escaped paths, incomplete references, and examples stay unchanged', () => {
  for (const source of [
    reference('https://domain.test/index.html'),
    reference('//domain.test/index.html'),
    reference('../secret.html'),
    reference('notes.txt'),
    reference('report.html').slice(0, -1),
    '`' + reference('report.html') + '`',
    '```text\n' + reference('report.html') + '\n```',
  ]) {
    assert.deepEqual(parse(source), parser.parse(source));
  }
});
