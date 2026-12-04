import type { Element, Root } from 'hast';

/** Add visual blocks above the reply while leaving its authored source links in place. */
export function rehypeHtmlVisualReplies() {
  return (tree: Root) => {
    const visuals = new Map<string, Element>();

    const collect = (parent: Root | Element) => {
      for (const child of parent.children) {
        if (child.type !== 'element') continue;
        const { href, title } = child.properties;
        if (child.tagName === 'a' && title === 'hoh-preview' && typeof href === 'string' &&
            !visuals.has(href)) {
          visuals.set(href, {
            type: 'element',
            tagName: 'a',
            properties: { href },
            data: { hohHtmlVisual: true },
            children: [],
          });
        }
        collect(child);
      }
    };

    collect(tree);
    if (visuals.size > 0) tree.children = [...visuals.values(), ...tree.children];
  };
}
