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
}

const transparent = '#00000000';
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

function canvasColor(styles: CSSStyleDeclaration): string {
  for (const role of ['--background', '--app-theme-canvas', 'background-color']) {
    const color = colorValue(styles.getPropertyValue(role).trim(), transparent);
    if (!color.endsWith('00')) return color;
  }
  return '#111111ff';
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
  const inset = surface.closest('[data-slot="sidebar-inset"]');
  const shell = inset?.closest('[data-hoh-shell]');
  const page = getComputedStyle(surface);
  const base = shell ? colorValue(getComputedStyle(shell).backgroundColor, transparent) : transparent;
  const backdrop: WorkspaceBackdrop = {
    color: base.endsWith('00') ? canvasColor(getComputedStyle(root)) : base,
    tint: inset ? colorValue(getComputedStyle(inset).backgroundColor, transparent) : transparent,
    foreground: colorValue(page.color, '#f2f1eeff'),
  };
  if (!shell || reduceTransparency || !root.classList.contains('dark')) return backdrop;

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
