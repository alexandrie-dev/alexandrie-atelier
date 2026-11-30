import type { Root } from 'mdast';

export const VISUALIZE_REFERENCE_START = '\uE200visualize\uE202';

// ChatGPT clients emit this reference as a complete paragraph. Feed it through
// the existing local-file link and preview path, including its native checks.
export function remarkVisualizeReference() {
  return (tree: Root, file: { value: unknown }) => {
    if (typeof file.value !== 'string') return;
    for (const node of tree.children) {
      if (node.type !== 'paragraph' || !node.position) continue;
      const source = file.value.slice(node.position.start.offset, node.position.end.offset).trim();
      if (!source.startsWith(VISUALIZE_REFERENCE_START) || !source.endsWith('\uE201') || source.length > 8_192) {
        continue;
      }
      try {
        const { path, title } = JSON.parse(source.slice(VISUALIZE_REFERENCE_START.length, -1)) as {
          path?: unknown;
          title?: unknown;
        };
        if (
          typeof path !== 'string' || !/\.html?$/i.test(path) || path.startsWith('//') ||
          /[\\\u0000-\u001f\u007f:]/u.test(path) || path.split('/').includes('..')
        ) continue;
        const label = typeof title === 'string' && title.trim() ? title.trim() : path.split('/').at(-1) ?? path;
        const url = path.split('/').map(encodeURIComponent).join('/');
        node.children = [{
          type: 'link',
          url: path.startsWith('/') || path.startsWith('./') ? url : './' + url,
          title: 'hoh-preview',
          children: [{ type: 'text', value: label }],
        }];
      } catch {
        // Keep malformed references visible as text.
      }
    }
  };
}
