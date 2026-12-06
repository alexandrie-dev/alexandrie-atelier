// The main and approval documents share the app origin but have separate stylesheets.
// Share only resolved palette values, without forwarding the imported stylesheet.
const STORAGE_KEY = 'hoh:approval-theme:v1';
const colorTokens = {
  '--approval-canvas': '--background',
  '--approval-surface': '--popover',
  '--approval-raised': '--surface-raised',
  '--approval-text': '--contrast-popover-foreground',
  '--approval-muted': '--contrast-muted-foreground',
  '--approval-border': '--contrast-border',
  '--approval-accent': '--primary',
  '--approval-accent-text': '--primary-foreground',
  '--approval-accent-hover': '--message-action-hover',
  '--approval-hover': '--accent',
  '--approval-focus': '--ring',
  '--approval-risk': '--destructive-foreground',
  '--approval-risk-surface': '--error-surface',
} as const;

const typeProperties = {
  '--approval-font': 'font-family',
  '--approval-code-font': 'font-family',
  '--approval-radius': 'border-radius',
} as const;

export function publishApprovalTheme() {
  const root = document.documentElement;
  let published = '';
  const publish = () => {
    // Theme-editor drafts belong to the editor session.
    if (root.dataset.themeId === '__preview') return;
    const styles = getComputedStyle(root);
    const values: Record<string, string> = {};
    for (const [name, source] of Object.entries(colorTokens)) {
      const color = styles.getPropertyValue(source).trim();
      if (!CSS.supports('color', color)) return;
      values[name] = color;
    }

    values['--approval-font'] = getComputedStyle(document.body).fontFamily;
    values['--approval-code-font'] = styles.getPropertyValue('--font-mono').trim();
    values['--approval-radius'] = styles.getPropertyValue('--radius').trim();
    const scheme = root.classList.contains('dark') ? 'dark' : 'light';
    const snapshot = JSON.stringify({ scheme, values });
    if (snapshot === published) return;
    try {
      localStorage.setItem(STORAGE_KEY, snapshot);
      published = snapshot;
    } catch {
      // The confirmation page can still render its default palette.
    }
  };
  new MutationObserver(publish).observe(root, {
    attributes: true,
    attributeFilter: ['class', 'data-theme-id', 'style'],
  });
  publish();
}

export function followApprovalTheme() {
  const root = document.documentElement;
  const apply = () => {
    let scheme: unknown;
    let values: Record<string, unknown> = {};
    try {
      const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? 'null');
      scheme = raw?.scheme;
      if (raw?.values && typeof raw.values === 'object') values = raw.values;
    } catch {
      // Storage is optional for the approval window.
    }
    const isValue = (property: string, value: unknown): value is string =>
      typeof value === 'string' && CSS.supports(property, value);
    if (
      (scheme !== 'dark' && scheme !== 'light') ||
      !Object.keys(colorTokens).every((name) => isValue('color', values[name]))
    ) {
      delete root.dataset.approvalTheme;
      return;
    }
    root.dataset.approvalTheme = scheme;
    for (const name of Object.keys(colorTokens)) {
      root.style.setProperty(name, String(values[name]));
    }
    for (const [name, property] of Object.entries(typeProperties)) {
      const value = values[name];
      if (isValue(property, value)) root.style.setProperty(name, value);
      else root.style.removeProperty(name);
    }
  };
  window.addEventListener('storage', (event) => {
    if (event.key === STORAGE_KEY || event.key === null) apply();
  });
  apply();
}
