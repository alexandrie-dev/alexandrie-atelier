import prismWallpaper from '../../assets/sidebar-wallpaper.webp?inline';

interface BackdropArt {
  source: string;
  x: number;
  y: number;
  width: number;
  height: number;
  fit: 'cover' | 'stretch';
}

interface WorkspaceBackdrop {
  color: string;
  tint: string;
  foreground: string;
  art?: BackdropArt;
  theme: WorkspaceTheme;
}

interface WorkspaceTheme {
  mode: 'light' | 'dark';
  reduceTransparency: boolean;
  surface: string;
  raised: string;
  overlay: string;
  foreground: string;
  mutedForeground: string;
  border: string;
  input: string;
  accent: string;
  accentForeground: string;
  focus: string;
  warning: string;
  warningForeground: string;
  warningSurface: string;
}

export const workspaceColorQueries = ['(prefers-color-scheme: dark)', '(forced-colors: active)'] as const;

const transparent = '#00000000';
const resolvedColors = new Map<string, string>();
let colorContext: string | undefined;
let swatch: CanvasRenderingContext2D | null | undefined;
let steelImage: { element: SVGSVGElement; width: number; height: number; source: string } | undefined;

function colorValue(value: string, fallback: string): string {
  if (swatch === undefined) {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    swatch = canvas.getContext('2d', { willReadFrequently: true });
  }
  if (!swatch || !CSS.supports('color', value)) return fallback;
  // Convert a single CSS color to bounded sRGB channels without sampling the window.
  swatch.clearRect(0, 0, 1, 1);
  swatch.fillStyle = fallback;
  swatch.fillStyle = value;
  swatch.fillRect(0, 0, 1, 1);
  const channels = swatch.getImageData(0, 0, 1, 1).data;
  return '#' + Array.from(channels, channel => channel.toString(16).padStart(2, '0')).join('');
}

type ReadThemeColor = (fallback: string, ...values: string[]) => string;

function readColorValues(styles: CSSStyleDeclaration, ...roles: string[]): string[] {
  return roles.map(role => styles.getPropertyValue(role).trim());
}

function readWorkspaceColorValues(styles: CSSStyleDeclaration) {
  return {
    surface: readColorValues(styles, '--card'),
    raised: readColorValues(styles, '--hoh-surface-raised', '--surface-raised'),
    overlay: readColorValues(styles, '--popover'),
    foreground: readColorValues(styles, '--contrast-card-foreground', '--card-foreground', '--foreground'),
    mutedForeground: readColorValues(styles, '--contrast-muted-foreground', '--muted-foreground'),
    border: readColorValues(styles, '--hoh-surface-edge', '--contrast-border', '--border'),
    input: readColorValues(styles, '--contrast-input', '--input'),
    accent: readColorValues(styles, '--primary'),
    accentForeground: readColorValues(styles, '--primary-foreground'),
    focus: readColorValues(styles, '--ring'),
    warning: readColorValues(styles, '--warning'),
    warningForeground: readColorValues(styles, '--warning-foreground'),
    warningSurface: readColorValues(styles, '--warning-surface'),
  };
}

function canvasColor(readColor: ReadThemeColor, values: string[]): string {
  for (const value of values) {
    const color = readColor(transparent, value);
    if (!color.endsWith('00')) return color;
  }
  return '#111111ff';
}

function readWorkspaceTheme(
  color: ReadThemeColor,
  values: ReturnType<typeof readWorkspaceColorValues>,
  dark: boolean,
  reduceTransparency: boolean,
): WorkspaceTheme {
  const surface = color(dark ? '#242428ff' : '#ffffffff', ...values.surface);
  const foreground = color(dark ? '#f2f1eeff' : '#17171aff', ...values.foreground);
  const border = color(dark ? '#79798180' : '#ccccd2ff', ...values.border);
  const accent = color(dark ? '#bbb9ffff' : '#4b4fb8ff', ...values.accent);
  const warning = color(dark ? '#ffb971ff' : '#b6681bff', ...values.warning);
  return {
    mode: dark ? 'dark' : 'light',
    reduceTransparency,
    surface,
    raised: color(surface, ...values.raised),
    overlay: color(surface, ...values.overlay),
    foreground,
    mutedForeground: color(dark ? '#c1c1c6ff' : '#55555eff', ...values.mutedForeground),
    border,
    input: color(border, ...values.input),
    accent,
    accentForeground: color(dark ? '#18182aff' : '#ffffffff', ...values.accentForeground),
    focus: color(accent, ...values.focus),
    warning,
    warningForeground: color(warning, ...values.warningForeground),
    warningSurface: color(dark ? '#ffb97129' : '#b6681b14', ...values.warningSurface),
  };
}

function steelSource(element: SVGSVGElement, width: number, height: number): string {
  if (steelImage?.element === element && steelImage.width === width && steelImage.height === height) {
    return steelImage.source;
  }
  // Copy only the shell's own decorative SVG. The pulse is a separate host animation.
  const art = element.cloneNode(true) as SVGSVGElement;
  art.setAttribute('width', String(width));
  art.setAttribute('height', String(height));
  art.querySelector('[data-steel-pulse]')?.remove();
  const xml = new XMLSerializer().serializeToString(art);
  const source = 'data:image/svg+xml;base64,' + btoa(String.fromCharCode(...new TextEncoder().encode(xml)));
  steelImage = { element, width, height, source };
  return source;
}

export function readWorkspaceBackdrop(surface: HTMLElement, reduceTransparency: boolean): WorkspaceBackdrop {
  const root = document.documentElement;
  const dark = root.classList.contains('dark');
  const inset = surface.closest('[data-slot="sidebar-inset"]');
  const shell = inset?.closest('[data-hoh-shell]');
  const page = getComputedStyle(surface);
  const base = shell ? colorValue(getComputedStyle(shell).backgroundColor, transparent) : transparent;
  const tint = inset ? colorValue(getComputedStyle(inset).backgroundColor, transparent) : transparent;
  const { color: foreground, colorScheme, forcedColorAdjust } = page;
  const workspaceValues = readWorkspaceColorValues(page);
  const rootStyles = base.endsWith('00') ? getComputedStyle(root) : undefined;
  const canvas = rootStyles && {
    colorScheme: rootStyles.colorScheme,
    values: readColorValues(rootStyles, '--background', '--app-theme-canvas', 'background-color'),
  };
  const context = JSON.stringify([
    foreground,
    forcedColorAdjust,
    ...workspaceColorQueries.map(query => matchMedia(query).matches),
  ]);
  if (colorContext !== context) {
    resolvedColors.clear();
    colorContext = context;
  }
  let probe: HTMLSpanElement | undefined;
  let probeStyles: CSSStyleDeclaration | undefined;
  let backdrop: WorkspaceBackdrop;
  try {
    const color = (scheme: string): ReadThemeColor => (fallback, ...values) => {
      for (const value of values) {
        const key = JSON.stringify([scheme, value, fallback]);
        const cached = resolvedColors.get(key);
        if (cached !== undefined) return cached;
        if (!CSS.supports('color', value)) continue;
        if (!probe) {
          probe = document.createElement('span');
          probe.style.setProperty('display', 'none', 'important');
          probe.style.setProperty('color', foreground, 'important');
          probe.style.setProperty('forced-color-adjust', forcedColorAdjust, 'important');
          root.append(probe);
        }
        if (probe.style.colorScheme !== scheme) {
          probe.style.setProperty('color-scheme', scheme, 'important');
        }
        probe.style.setProperty('background-color', value, 'important');
        probeStyles ??= getComputedStyle(probe);
        const resolved = colorValue(probeStyles.backgroundColor, fallback);
        if (resolvedColors.size === 64) resolvedColors.clear();
        resolvedColors.set(key, resolved);
        return resolved;
      }
      return fallback;
    };
    backdrop = {
      color: canvas ? canvasColor(color(canvas.colorScheme), canvas.values) : base,
      tint,
      foreground: colorValue(foreground, '#f2f1eeff'),
      theme: readWorkspaceTheme(color(colorScheme), workspaceValues, dark, reduceTransparency),
    };
  } finally {
    probe?.remove();
  }
  if (!shell || reduceTransparency || !dark) return backdrop;

  const { x, y, width, height } = shell.getBoundingClientRect();
  if (width <= 0 || height <= 0) return backdrop;
  const theme = root.dataset.themeId;
  if (theme === 'hoh.midnight-prism') {
    backdrop.art = { source: prismWallpaper, x, y, width, height, fit: 'cover' };
  } else if (theme === 'hoh') {
    const steel = shell.querySelector<SVGSVGElement>(':scope > svg[data-hoh-steel-backdrop]');
    if (steel) backdrop.art = { source: steelSource(steel, width, height), x, y, width, height, fit: 'stretch' };
  }
  return backdrop;
}
