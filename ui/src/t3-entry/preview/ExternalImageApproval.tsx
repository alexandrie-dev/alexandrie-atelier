import { useState } from 'react';

type ShowExternalImage = (threadId: string, path: string) => Promise<boolean>;

export function externalImageApproval(): ShowExternalImage | undefined {
  return (globalThis as typeof globalThis & { __HOH_EXTERNAL_IMAGE__?: ShowExternalImage })
    .__HOH_EXTERNAL_IMAGE__;
}

interface Props {
  threadId: string;
  path: string;
  alt: string;
  copyMarkdown: string | undefined;
  onConfirmed: () => Promise<void>;
}

export function ExternalImageApproval({ threadId, path, alt, copyMarkdown, onConfirmed }: Props) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const approve = async () => {
    const show = externalImageApproval();
    if (!show || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (await show(threadId, path)) await onConfirmed();
    } catch (failure) {
      const detail = failure instanceof Error ? failure.message : failure;
      setError(typeof detail === 'string' ? detail : 'The image could not be shown.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <span data-markdown-copy={copyMarkdown} className="inline-flex flex-wrap items-center gap-2 rounded-md border border-border bg-muted/40 px-2 py-1 text-xs">
      <span className="text-muted-foreground">{alt || 'Image outside the project'}</span>
      <button
        type="button"
        className="rounded px-1.5 py-0.5 text-foreground hover:bg-accent focus-visible:outline-ring"
        disabled={busy}
        onClick={event => {
          if (!event.nativeEvent.isTrusted) return;
          event.preventDefault();
          event.stopPropagation();
          void approve();
        }}
      >
        {busy ? 'Opening…' : 'Show image…'}
      </button>
      {error && <span role="status" className="text-muted-foreground">{error}</span>}
    </span>
  );
}
