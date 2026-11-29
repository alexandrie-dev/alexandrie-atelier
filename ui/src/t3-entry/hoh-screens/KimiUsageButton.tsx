import type { ComponentProps } from 'react';
import { ExternalLinkIcon } from 'lucide-react';
import { ensureLocalApi } from '~/localApi';
import { Button } from '~/components/ui/button';

const KIMI_USAGE_URL = 'https://www.kimi.com/membership/subscription?tab=quota';

export function KimiUsageButton(props: Omit<ComponentProps<typeof Button>, 'onClick'>) {
  return (
    <Button
      size="xs"
      variant="ghost"
      {...props}
      onClick={() => void ensureLocalApi().shell.openExternal(KIMI_USAGE_URL)}
    >
      View Kimi usage
      <ExternalLinkIcon className="size-3.5" aria-hidden />
    </Button>
  );
}
