import type { ComponentProps } from 'react';
import { ExternalLinkIcon } from 'lucide-react';
import { ensureLocalApi } from '~/localApi';
import { Button } from '~/components/ui/button';
import { useGT, useLocale } from 'gt-react';
import { useRef, useState } from 'react';
import { tryOpenExternal } from './usage.logic';

const KIMI_USAGE_URL = 'https://www.kimi.com/membership/subscription?tab=quota';

export function KimiUsageButton(props: Omit<ComponentProps<typeof Button>, 'onClick'>) {
  const gt = useGT();
  const locale = useLocale();
  const russian = locale.toLowerCase().startsWith('ru');
  const [failed, setFailed] = useState(false);
  const [opening, setOpening] = useState(false);
  const requestPending = useRef(false);
  const openUsage = async () => {
    if (requestPending.current) return;
    requestPending.current = true;
    setOpening(true);
    setFailed(false);
    try {
      setFailed(!(await tryOpenExternal(() => ensureLocalApi().shell.openExternal(KIMI_USAGE_URL))));
    } finally {
      requestPending.current = false;
      setOpening(false);
    }
  };
  return (
    <span className="inline-flex flex-wrap items-center gap-2">
      {failed ? <span role="alert">{russian ? 'Не удалось открыть страницу лимитов Kimi.' : gt('Could not open the Kimi usage page.')}</span> : null}
      <Button
        size="xs"
        variant="ghost"
        {...props}
        disabled={props.disabled || opening}
        onClick={() => void openUsage()}
      >
        {failed
          ? russian ? 'Повторить открытие лимитов Kimi' : gt('Retry opening Kimi usage')
          : russian ? 'Лимиты Kimi' : gt('View Kimi usage')}
        <ExternalLinkIcon className="size-3.5" aria-hidden />
      </Button>
    </span>
  );
}
