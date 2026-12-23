import { useEffect, useSyncExternalStore } from 'react';

// Separate built-ins and installed packages even when their identifiers match.
// Overrides belong to the profile, independent of the installed version.
export type LogoKey = `package:${string}` | `builtin:${string}`;
const logos = new Map<LogoKey, string | null>();
const listeners = new Set<() => void>();
const loading = new Set<LogoKey>();

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function storage(key: LogoKey, value?: string | null) {
  return new Promise<string | null>((resolve, reject) => {
    const open = indexedDB.open('atelier-plugin-logos', 1);
    open.onupgradeneeded = () => open.result.createObjectStore('images');
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      try {
        const tx = db.transaction('images', value === undefined ? 'readonly' : 'readwrite');
        const store = tx.objectStore('images');
        tx.onabort = () => reject(tx.error);
        if (value === undefined) {
          const request = store.get(key);
          tx.oncomplete = () => resolve(request.result ?? null);
        } else {
          if (value === null) store.delete(key);
          else store.put(value, key);
          tx.oncomplete = () => resolve(value);
        }
      } catch (error) {
        reject(error);
      } finally {
        db.close();
      }
    };
  });
}

function publish(key: LogoKey, value: string | null) {
  logos.set(key, value);
  for (const listener of listeners) listener();
}

export function useLogoOverride(key: LogoKey) {
  useEffect(() => {
    if (logos.has(key) || loading.has(key)) return;
    loading.add(key);
    void storage(key).then(value => {
      if (!logos.has(key)) publish(key, value);
    }).catch(() => { /* Keep the packaged artwork when storage is unavailable. */ })
      .finally(() => loading.delete(key));
  }, [key]);
  return useSyncExternalStore(subscribe, () => logos.get(key) ?? null);
}

export function isLogo(value: unknown): value is string {
  return typeof value === 'string' &&
    /^data:image\/(?:png|jpeg|webp|gif|avif|svg\+xml);base64,[A-Za-z0-9+/]+={0,2}$/.test(value);
}

async function readLogo(file: File) {
  const url = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
  if (!isLogo(url)) throw new Error('Unsupported image');
  const image = new Image();
  image.src = url;
  await image.decode();
  return url;
}

export async function changeLogo(key: LogoKey, file: File | null) {
  const value = file && await readLogo(file).catch(() => {
    throw new Error('Cannot open this image. Choose a PNG, JPEG, WebP, GIF, AVIF or SVG file.');
  });
  await storage(key, value).catch(() => {
    throw new Error('Could not save your logo preference in this profile.');
  });
  publish(key, value);
}
