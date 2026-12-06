import assert from 'node:assert/strict';
import test from 'node:test';
import remarkParse from 'remark-parse';
import remarkRehype from 'remark-rehype';
import { unified } from 'unified';
import { rehypeHtmlVisualReplies } from '../src/t3-entry/preview/html-visual-replies.ts';
import { remarkVisualizeReference, VISUALIZE_REFERENCE_START } from '../src/t3-entry/preview/visualize-reference.ts';

test('marked HTML visuals come before the prose and the original source links', () => {
  const markdown = [
    'Here is the report.',
    '',
    'Open the HTML file [index.html](./index.html "hoh-preview").',
    '',
    'See [also](./index.html "hoh-preview"), [second][report] and [source](notes.html).',
    '',
    '[report]: ./other.html "hoh-preview"',
    '',
    '```markdown',
    '[literal](ignored.html "hoh-preview")',
    '```',
  ].join('\n');
  const parser = unified().use(remarkParse).use(remarkRehype);
  const original = parser.runSync(parser.parse(markdown));
  const withVisuals = structuredClone(original);

  rehypeHtmlVisualReplies()(withVisuals);

  const [first, second, ...reply] = withVisuals.children;
  assert.equal(first.data.hohHtmlVisual, true);
  assert.equal(first.properties.href, './index.html');
  assert.equal(second.data.hohHtmlVisual, true);
  assert.equal(second.properties.href, './other.html');
  assert.deepEqual(reply, original.children);
});

test('visualize references also keep their source link below the visual', () => {
  const markdown = VISUALIZE_REFERENCE_START + JSON.stringify({ path: '/work/report.html' }) + '\uE201';
  const parser = unified().use(remarkParse).use(remarkVisualizeReference)
    .use(remarkRehype).use(rehypeHtmlVisualReplies);
  const tree = parser.runSync(parser.parse(markdown), markdown);
  assert.equal(tree.children[0].data.hohHtmlVisual, true);
  assert.equal(tree.children[0].properties.href, '/work/report.html');
  assert.equal(tree.children[1].children[0].properties.href, '/work/report.html');
});
