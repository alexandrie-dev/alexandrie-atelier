// Wallpaper belongs to this desktop profile. It is never part of T3 theme JSON.
export const wallpapers = [
  { id: 'theme', label: 'Theme' },
  { id: 'aurora', label: 'Aurora' },
  { id: 'summit', label: 'Alpine' },
  { id: 'ember', label: 'Ember' },
  { id: 'plain', label: 'Plain' },
  { id: 'photo', label: 'My photo' },
] as const;

export type Wallpaper = typeof wallpapers[number]['id'];
type Photo = { bytes: ArrayBuffer; type: string };
type GlassPalette = { base: string; glow: string };
type State = { palette?: GlassPalette; selected: Wallpaper; photoUrl: string | null; pending: boolean; error?: string };

let state: State = { selected: 'theme', photoUrl: null, pending: true };
const listeners = new Set<() => void>();
export function wallpaperSnapshot() { return state; }
export function subscribeWallpaper(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function update(next: State) {
  const root = document.documentElement;
  const previous = state.photoUrl;
  state = next;
  if (state.selected === 'theme') delete root.dataset.atelierWallpaper;
  else root.dataset.atelierWallpaper = state.selected;
  if (state.photoUrl) root.style.setProperty('--atelier-photo', `url("${state.photoUrl}")`);
  else root.style.removeProperty('--atelier-photo');
  if (state.selected === 'photo' && state.palette) {
    root.style.setProperty('--wallpaper-base', state.palette.base);
    root.style.setProperty('--wallpaper-glow', state.palette.glow);
  } else {
    root.style.removeProperty('--wallpaper-base');
    root.style.removeProperty('--wallpaper-glow');
  }
  if (previous && previous !== state.photoUrl) URL.revokeObjectURL(previous);
  for (const listener of listeners) listener();
}

// One transaction for the choice and photo. Switching presets does not copy
// the image or discard it. ArrayBuffer also works in WebKit's IndexedDB.
function storage(change?: { selected: Wallpaper; photo?: Photo | null }) {
  return new Promise<{ selected: Wallpaper; photo?: Photo }>((resolve, reject) => {
    const open = indexedDB.open('atelier-wallpaper', 1);
    open.onupgradeneeded = () => open.result.createObjectStore('settings');
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      try {
        const tx = db.transaction('settings', change ? 'readwrite' : 'readonly');
        const store = tx.objectStore('settings');
        tx.onabort = () => reject(tx.error);
        if (change) {
          store.put(change.selected, 'selected');
          if (change.photo === null) store.delete('photo');
          else if (change.photo) store.put(change.photo, 'photo');
          tx.oncomplete = () => resolve({ selected: change.selected });
        } else {
          const selected = store.get('selected');
          const photo = store.get('photo');
          tx.oncomplete = () => resolve({
            selected: wallpapers.find(item => item.id === selected.result)?.id ?? 'theme',
            photo: photo.result,
          });
        }
      } catch (error) {
        reject(error);
      } finally {
        db.close();
      }
    };
  });
}

// Read a thumbnail once per decoded photo, never on a card render or scroll.
// Group by hue so complementary colors don't average to grey. Lightness is
// controlled by the active theme, independently of photo exposure.
function photoPalette(image: HTMLImageElement): GlassPalette | undefined {
  try {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 32;
    const context = canvas.getContext('2d');
    if (!context) return;
    context.drawImage(image, 0, 0, 32, 32);
    const { data } = context.getImageData(0, 0, 32, 32);
    return glassPalette(data);
  } catch {
    // A blocked canvas read must not prevent using the image as wallpaper.
    return;
  }
}

export function glassPalette(data: Uint8ClampedArray): GlassPalette | undefined {
  const bins = Array.from({ length: 12 }, (_, i) => ({ hue: i * 30, weight: 0 }));
  let coverage = 0;
  for (let i = 0; i < data.length; i += 4) {
    const r = data[i]!;
    const g = data[i + 1]!;
    const b = data[i + 2]!;
    const alpha = data[i + 3]! / 255;
    const chroma = Math.max(r, g, b) - Math.min(r, g, b);
    coverage += alpha;
    if (chroma < 8) continue;
    const angle = Math.atan2(Math.sqrt(3) * (g - b), 2 * r - g - b);
    const index = Math.round(angle * 6 / Math.PI);
    bins[(index + 12) % 12]!.weight += alpha * chroma;
  }
  if (!coverage) return;
  bins.sort((a, b) => b.weight - a.weight);
  const main = bins[0]!;
  const second = bins.find(bin => {
    const distance = Math.abs(bin.hue - main.hue);
    return distance >= 60 && distance <= 300 && bin.weight >= main.weight * .15;
  }) ?? main;
  // Preserve muted and monochrome images even when one pixel is colorful.
  const meanChroma = bins.reduce((n, bin) => n + bin.weight, 0) / coverage;
  const saturation = Math.min(85, Math.round(3 * meanChroma));
  return {
    base: `hsl(${main.hue} ${saturation}% 55%)`,
    glow: `hsl(${second.hue} ${saturation}% 66%)`,
  };
}

async function decodePhoto(photo: Photo) {
  const url = URL.createObjectURL(new Blob([photo.bytes], { type: photo.type }));
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    return { photoUrl: url, palette: photoPalette(image) };
  } catch (error) {
    URL.revokeObjectURL(url);
    throw error;
  }
}

export async function restoreWallpaper() {
  try {
    const { selected, photo } = await storage();
    const preview = photo ? await decodePhoto(photo) : { photoUrl: null };
    update({ selected: selected === 'photo' && !preview.photoUrl ? 'theme' : selected, ...preview, pending: false });
  } catch {
    update({ ...state, pending: false, error: 'Could not load the saved background.' });
  }
}

export async function chooseWallpaper(selected: Wallpaper, file?: File | null) {
  if (state.pending) return;
  if (selected === 'photo' && !file && !state.photoUrl) return;
  update({ ...state, pending: true, error: undefined });
  let preview: Pick<State, 'photoUrl' | 'palette'> = { photoUrl: state.photoUrl, palette: state.palette };
  let photo: Photo | null | undefined;
  if (file) {
    try {
      photo = { bytes: await file.arrayBuffer(), type: file.type };
      preview = await decodePhoto(photo);
    } catch {
      update({ ...state, pending: false, error: 'Could not open this image. Choose a different photo.' });
      return;
    }
  } else if (file === null) {
    preview = { photoUrl: null };
    photo = null;
  }
  try {
    await storage({ selected, photo });
    update({ selected, ...preview, pending: false });
  } catch {
    if (preview.photoUrl && preview.photoUrl !== state.photoUrl) URL.revokeObjectURL(preview.photoUrl);
    update({ ...state, pending: false, error: 'Could not save this background on your device.' });
  }
}
