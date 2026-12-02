import { useGT } from 'gt-react';

function reasonOf(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error && typeof error === 'object') {
    const message = (error as { message?: unknown }).message;
    if (typeof message === 'string' && message.trim()) return message;
  }
  return 'The engine could not read this folder.';
}

export function ComposerSearchFailure(props: { error: unknown; onRetry?: () => void }) {
  const gt = useGT();
  return (
    <div role="alert" className="mx-3 mt-3 rounded-lg border border-destructive/30 bg-destructive/5 px-3 py-2.5 text-sm sm:mx-4">
      <p className="text-destructive">{gt('Could not search files. {reason}', { reason: reasonOf(props.error) })}</p>
      <button
        type="button"
        className="mt-2 rounded-md px-2 py-1 text-xs font-medium text-foreground hover:bg-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
        onMouseDown={(event) => event.preventDefault()}
        onClick={() => props.onRetry?.()}
      >
        {gt('Retry search')}
      </button>
    </div>
  );
}
