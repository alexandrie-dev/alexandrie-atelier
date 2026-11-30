import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState, type ReactNode } from 'react';

interface Raster {
  dataBase64: string;
  mimeType: string;
  sizeBytes: number;
}

export function RemoteMarkdownImage({
  url,
  alt,
  renderImage,
}: {
  url: string;
  alt: string;
  renderImage: (src: string) => ReactNode;
}) {
  const [src, setSrc] = useState<string>();
  const [error, setError] = useState<string>();
  const [loading, setLoading] = useState(false);
  const resource = useRef<{ mounted: boolean; pending: boolean; src?: string }>({ mounted: true, pending: false });
  useEffect(() => {
    const active = resource.current;
    active.mounted = true;
    return () => {
      active.mounted = false;
      if (active.src) URL.revokeObjectURL(active.src);
    };
  }, []);

  async function load() {
    const active = resource.current;
    if (active.pending || active.src) return;
    active.pending = true;
    setLoading(true);
    setError(undefined);
    try {
      const raster = await invoke<Raster>('read_remote_image', { url });
      if (!active.mounted) return;
      const binary = atob(raster.dataBase64);
      if (binary.length !== raster.sizeBytes) throw new Error('The image download was incomplete.');
      const bytes = new Uint8Array(binary.length);
      for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index);
      const objectUrl = URL.createObjectURL(new Blob([bytes], { type: raster.mimeType }));
      active.src = objectUrl;
      setSrc(objectUrl);
    } catch (failure) {
      if (active.mounted) {
        setError(typeof failure === 'string' ? failure : 'Could not load the remote image.');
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
