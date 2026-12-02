import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState, type ReactNode } from 'react';

interface Raster {
  dataBase64: string;
  mimeType: string;
  sizeBytes: number;
}

interface PreviewProps {
  url: string;
  alt: string;
  renderImage: (src: string) => ReactNode;
}

const MAX_CACHED_IMAGE_BYTES = 64 * 1024 * 1024;
const MAX_CACHED_IMAGES = 24;
const loadedImages = new Map<string, Blob>();
const pendingImages = new Map<string, Promise<Blob>>();
let cachedBytes = 0;

function rememberImage(url: string, image: Blob) {
  if (image.size > MAX_CACHED_IMAGE_BYTES) return;
  loadedImages.set(url, image);
  cachedBytes += image.size;
  for (const [oldUrl, oldImage] of loadedImages) {
    if (loadedImages.size <= MAX_CACHED_IMAGES && cachedBytes <= MAX_CACHED_IMAGE_BYTES) break;
    loadedImages.delete(oldUrl);
    cachedBytes -= oldImage.size;
  }
}

function loadRemoteImage(url: string): Promise<Blob> {
  const cached = loadedImages.get(url);
  if (cached) return Promise.resolve(cached);
  const pending = pendingImages.get(url);
  if (pending) return pending;

  const request = invoke<Raster>('read_remote_image', { url }).then(raster => {
    const binary = atob(raster.dataBase64);
    if (binary.length !== raster.sizeBytes) throw new Error('The image download was incomplete.');
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index);
    const image = new Blob([bytes], { type: raster.mimeType });
    rememberImage(url, image);
    return image;
  }).finally(() => pendingImages.delete(url));
  pendingImages.set(url, request);
  return request;
}

export function RemoteMarkdownImage(props: PreviewProps) {
  return <RemoteImagePreview key={props.url} {...props} />;
}

function RemoteImagePreview({ url, alt, renderImage }: PreviewProps) {
  const [image, setImage] = useState(() => loadedImages.get(url));
  const [src, setSrc] = useState<string>();
  const [error, setError] = useState<string>();
  const [loading, setLoading] = useState(false);
  const resource = useRef({ mounted: true, pending: false });
  useEffect(() => {
    const active = resource.current;
    active.mounted = true;
    return () => { active.mounted = false; };
  }, []);
  useEffect(() => {
    if (!image) return;
    const objectUrl = URL.createObjectURL(image);
    setSrc(objectUrl);
    return () => URL.revokeObjectURL(objectUrl);
  }, [image]);

  async function load() {
    const active = resource.current;
    if (active.pending || image) return;
    active.pending = true;
    setLoading(true);
    setError(undefined);
    try {
      const loaded = await loadRemoteImage(url);
      if (active.mounted) setImage(loaded);
    } catch (failure) {
      if (active.mounted) {
        setError(typeof failure === 'string' ? failure : failure instanceof Error ? failure.message : 'Could not load the remote image.');
      }
    } finally {
      active.pending = false;
      if (active.mounted) setLoading(false);
    }
  }

  if (src) return renderImage(src);
  return (
    <span className="my-2 inline-flex max-w-full flex-wrap items-center gap-2 rounded-lg border p-2 text-sm">
      {alt && <span className="break-words">{alt}</span>}
      <button
        type="button"
        className="rounded-md border px-2 py-1 hover:bg-muted focus-visible:outline-2"
        disabled={loading}
        onClick={(event) => {
          if (!event.nativeEvent.isTrusted) return;
          event.preventDefault();
          event.stopPropagation();
          void load();
        }}
      >
        {loading ? 'Loading image…' : error ? 'Retry image' : 'Load remote image'}
      </button>
      {error && <span role="status" className="text-muted-foreground">{error}</span>}
    </span>
  );
}
