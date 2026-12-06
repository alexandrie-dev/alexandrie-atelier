import { T } from 'gt-react';
import { Suspense, use } from 'react';
import { Dialog, DialogHeader, DialogPanel, DialogPopup, DialogTitle } from '~/components/ui/dialog';

import { SKILL_PREVIEW_PREFIX } from '../hoh-host/composer';
import { HOH_ENVIRONMENT_ID } from '../hoh-host/config';
import type { HohHost } from '../hoh-host/host';

export type SkillPreview = { contents: string } | { error: string };

export function skillViewAction(
  environmentId: string | null,
  path: string | undefined,
  openFile: (path: string) => void,
): (() => void | Promise<string>) | undefined {
  if (!environmentId || !path) return undefined;
  if (environmentId !== HOH_ENVIRONMENT_ID) return () => openFile(path);
  if (!path.startsWith(SKILL_PREVIEW_PREFIX)) return undefined;
  return async () => {
    const host = (globalThis as { __HOH_HOME__?: HohHost['home'] }).__HOH_HOME__;
    if (!host) throw new Error('Atelier could not load the skill instructions.');
    return host.readSkillInstructions(path);
  };
}

export function SkillInstructionsDialog({ label, preview, close }: {
  label: string;
  preview: Promise<SkillPreview>;
  close: () => void;
}) {
  return (
    <Dialog open onOpenChange={open => { if (!open) close(); }}>
      <DialogPopup className="max-w-3xl">
        <DialogHeader>
          <DialogTitle><T>Skill instructions</T></DialogTitle>
          <p className="text-sm break-all text-muted-foreground">{label}</p>
        </DialogHeader>
        <DialogPanel>
          <Suspense fallback={<p role="status" className="text-sm text-muted-foreground"><T>Loading…</T></p>}>
            <SkillInstructionsText preview={preview} />
          </Suspense>
        </DialogPanel>
      </DialogPopup>
    </Dialog>
  );
}

function SkillInstructionsText({ preview }: { preview: Promise<SkillPreview> }) {
  const result = use(preview);
  if ('error' in result) return <p role="alert" className="text-sm text-destructive-foreground">{result.error}</p>;
  return <pre tabIndex={0} className="whitespace-pre-wrap pb-1 text-sm [overflow-wrap:anywhere]">{result.contents}</pre>;
}
