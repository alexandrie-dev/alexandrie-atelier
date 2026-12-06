import { invoke } from '@tauri-apps/api/core';
import { Link } from '@tanstack/react-router';
import { RotateCcwIcon } from 'lucide-react';
import { ProviderInstanceIcon } from '~/components/chat/ProviderInstanceIcon';
import { Button } from '~/components/ui/button';
import { ResetCreditDialog } from '~/components/usage/UsageLimits';
import { randomUUID } from '~/lib/utils';
import { resetCreditChoices, type ResetCreditChoice } from '@t3tools/shared/usageLimitsCopy';
import { useEnvironmentProviders, usePrimaryEnvironment } from '~/state/environments';
import { ProviderDriverKind, ProviderInstanceId, type EnvironmentId, type ServerProvider } from '@t3tools/contracts';
import { usePrimarySettings } from '~/hooks/useSettings';
import { useGT, useLocale, useMessages } from 'gt-react';
import { useEffect, useState } from 'react';

import type { ExecutorLimitsResetParams, ExecutorLimitsResetResult, ExecutorLimitsResult } from '../../protocol';
import { KimiUsageButton } from './KimiUsageButton';
import { usageDateTimeFormat, usageLimitCheckExecutors, visibleUsageExecutors } from './usage.logic';
import './usage.css';

const providers = [
  { executor: 'codex', driver: 'codex', title: 'Codex' },
  { executor: 'claude', driver: 'claudeAgent', title: 'Claude' },
  { executor: 'kimi', driver: 'kimi', title: 'Kimi Code' },
  { executor: 'pi', driver: 'pi', title: 'Pi' },
] as const;

type Provider = typeof providers[number];
type LimitWindow = ExecutorLimitsResult['windows'][number];
type Snapshot = ExecutorLimitsResult & { checkedAt: number };
type ProviderState = { status: ExecutorLimitsResult['state'] | 'loading'; snapshot?: Snapshot };
type Translate = ReturnType<typeof useGT>;

function stateAfterCheck(previous: ProviderState, result: ExecutorLimitsResult): ProviderState {
  return {
    status: result.state,
    snapshot: result.state === 'available' ? { ...result, checkedAt: Date.now() } : previous.snapshot,
  };
}

function text(locale: string, gt: Translate, english: string, russian: string) {
  return locale.toLowerCase().startsWith('ru') ? russian : gt(english);
}

function windowLabel(window: LimitWindow, gt: Translate, locale: string) {
  const minutes = window.windowMinutes;
  if (!minutes) return window.name ?? text(locale, gt, 'Account limit', 'Лимит аккаунта');
  let duration: string;
  if (minutes === 10080) duration = text(locale, gt, 'Weekly', 'За неделю');
  else if (minutes === 1440) duration = text(locale, gt, 'Daily', 'За день');
  else if (locale.toLowerCase().startsWith('ru')) duration = minutes % 60 === 0
    ? `${minutes / 60} ч`
    : `${minutes} мин`;
  else duration = minutes % 60 === 0
    ? gt('{count} hr', { count: minutes / 60 })
    : gt('{count} min', { count: minutes });
  return window.name ? `${duration} · ${window.name}` : duration;
}

const inFlight = new Map<Provider['executor'], Promise<ExecutorLimitsResult>>();

type ResetResult = { message: string; limits: ExecutorLimitsResult };
let resetInFlight: Promise<ResetResult> | undefined;
let retryReset: ExecutorLimitsResetParams | undefined;

const resetMessages: Record<ExecutorLimitsResetResult['outcome'], string> = {
  reset: 'Codex reset applied.',
  alreadyRedeemed: 'Codex already applied this reset.',
  nothingToReset: 'Codex has no eligible quota window to reset.',
  noCredit: 'No Codex reset credits are available.',
};

function readLimits(executor: Provider['executor']) {
  const pending = inFlight.get(executor);
  if (pending) return pending;
  const request = invoke<ExecutorLimitsResult>('engine_request', {
    method: 'hoh/executor/limits',
    params: { executor },
  }).catch((): ExecutorLimitsResult => ({ state: 'failed', windows: [] }))
    .finally(() => { inFlight.delete(executor); });
  inFlight.set(executor, request);
  return request;
}

async function resetCodexLimits(creditId: string | undefined): Promise<ResetResult> {
  const params = retryReset && retryReset.creditId === creditId
    ? retryReset
    : { executor: 'codex', idempotencyKey: randomUUID(), ...(creditId ? { creditId } : {}) };
  let message: string;
  try {
    const result = await invoke<ExecutorLimitsResetResult>('engine_request', {
      method: 'hoh/executor/limits/reset',
      params,
    });
    retryReset = undefined;
    message = resetMessages[result.outcome];
  } catch {
    // The provider may have applied the reset before the connection failed.
    retryReset = params;
    message = 'Could not confirm the Codex reset.';
  }
  // An earlier read can still contain the quota and credit balance from before the reset.
  await inFlight.get('codex');
  return { message, limits: await readLimits('codex') };
}

function CodexReset({ state, onRefresh }: {
  state: ProviderState;
  onRefresh: (limits: ExecutorLimitsResult) => void;
}) {
  const messages = useMessages();
  const [dialogOpen, setDialogOpen] = useState(false);
  const [confirmation, setConfirmation] = useState<ResetCreditChoice | null>(null);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState('');
  const credits = state.snapshot?.resetCredits;
  const creditId = credits?.nextCreditId ?? undefined;
  const [choice] = credits?.availableCount ? resetCreditChoices(
    {
      availableCount: credits.availableCount,
      ...(credits.nextExpiresAt ? { nextExpiresAt: new Date(credits.nextExpiresAt * 1000).toISOString() } : {}),
    },
    { instanceId: ProviderInstanceId.make('codex'), ...(creditId ? { creditId } : {}) },
    Date.now(),
    true,
    messages,
  ) : [];
  const enabled = !!choice && state.status === 'available' && !busy;
  const canConfirm = dialogOpen && enabled && confirmation !== null && confirmation.input.creditId === creditId;

  const redeem = async () => {
    if (!canConfirm || resetInFlight) return;
    setDialogOpen(false);
    setBusy(true);
    setStatus('');
    resetInFlight = resetCodexLimits(creditId).finally(() => { resetInFlight = undefined; });
    try {
      const { message, limits } = await resetInFlight;
      onRefresh(limits);
      setStatus(message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {choice ? (
        <div className="flex flex-wrap items-center gap-3 text-xs text-muted-foreground">
          <span>{choice.summary}</span>
          <Button size="xs" variant="outline" disabled={!enabled} onClick={() => {
            setConfirmation(choice);
            setDialogOpen(true);
          }}>
            {busy ? 'Using…' : choice.actionLabel}
          </Button>
        </div>
      ) : null}
      {status ? <p role="status">{status}</p> : null}
      <ResetCreditDialog
        open={dialogOpen}
        onOpenChange={setDialogOpen}
        choice={confirmation}
        onConfirm={() => void redeem()}
        disabled={!canConfirm}
      />
    </>
  );
}

function ProviderLimits({ provider, state, codexSetup, onRetry, onRefreshCodex, dateTime }: {
  provider: Provider;
  state: ProviderState;
  codexSetup?: { environmentId: EnvironmentId; provider: ServerProvider };
  onRetry(): void;
  onRefreshCodex(limits: ExecutorLimitsResult): void;
  dateTime: Intl.DateTimeFormat;
}) {
  const gt = useGT();
  const locale = useLocale();
  const { title } = provider;
  const { status, snapshot } = state;

  const missingCodex = codexSetup?.provider.installed === false;
  const codexNeedsSignIn = codexSetup?.provider.auth.status === 'unauthenticated';
  const setupLabel = missingCodex ? text(locale, gt, 'Set up Codex', 'Настроить Codex') : codexNeedsSignIn ? text(locale, gt, 'Sign in to Codex', 'Войти в Codex') : null;
  const message = {
    loading: text(locale, gt, 'Checking account limits…', 'Проверяем лимиты аккаунта…'),
    available: snapshot?.windows.length ? '' : text(locale, gt, 'The provider returned no quota windows for this account.', 'Сервис не сообщил лимиты этого аккаунта.'),
    unavailable: provider.executor === 'pi'
      ? text(locale, gt, 'Account limits are unavailable for Pi through the Atelier integration.', 'Интеграция Atelier не предоставляет данные о лимитах Pi.')
      : provider.executor === 'kimi'
      ? text(locale, gt, 'Install Kimi Code CLI 2.7 or later and sign in to see your subscription limits here.', 'Установите Kimi Code CLI 2.7 или новее и войдите в аккаунт, чтобы увидеть лимиты подписки.')
      : text(locale, gt, 'This provider does not expose account quotas through its Atelier integration.', 'Atelier не получает лимиты этого сервиса.'),
    failed: provider.executor === 'kimi'
      ? text(locale, gt, 'Could not read Kimi Code account limits. Refresh to try again.', 'Не удалось прочитать лимиты Kimi Code. Обновите страницу и повторите попытку.')
      : text(locale, gt, 'Could not read account limits. Try again.', 'Не удалось прочитать лимиты аккаунта. Повторите попытку.'),
  }[status];

  return (
    <section className="hoh-usage__provider" aria-label={title} data-provider={provider.executor}>
      <header className="hoh-usage__provider-header">
        <h2><ProviderInstanceIcon driverKind={ProviderDriverKind.make(provider.driver)} displayName={title} iconClassName="size-4" />{title}</h2>
        <div className="flex flex-wrap items-center gap-2">
          {snapshot ? (
            <time dateTime={new Date(snapshot.checkedAt).toISOString()}>
              {status === 'available' ? text(locale, gt, 'Updated', 'Обновлено') : text(locale, gt, 'Last successful check', 'Последняя успешная проверка')} {dateTime.format(snapshot.checkedAt)}
            </time>
          ) : null}
          {provider.executor === 'kimi' ? <KimiUsageButton /> : null}
        </div>
      </header>
      {setupLabel && codexSetup ? (
        <div className="flex flex-wrap items-center gap-2">
          <p role="status">{missingCodex ? text(locale, gt, 'Codex is not installed.', 'Codex не установлен.') : text(locale, gt, 'Codex is signed out.', 'В Codex не выполнен вход.')}</p>
          <Button size="sm" variant="outline" nativeButton={false} render={
            <Link to="/settings/providers" search={{ environmentId: codexSetup.environmentId, instanceId: codexSetup.provider.instanceId }} />
          }>{setupLabel}</Button>
        </div>
      ) : (
        <>
          {message ? <p role="status">{message}</p> : null}
          {provider.executor === 'codex' && status === 'failed' ? (
            <Button type="button" size="sm" variant="outline" onClick={onRetry}>Retry</Button>
          ) : null}
        </>
      )}
      {snapshot?.windows.map((window, index) => {
        const label = windowLabel(window, gt, locale);
        const reset = window.resetsAt ? new Date(window.resetsAt * 1000) : undefined;
        const windowMs = (window.windowMinutes ?? 0) * 60_000;
        const pace = reset && windowMs > 0
          ? Math.max(0, Math.min(100, 100 * (reset.getTime() - Date.now()) / windowMs))
          : null;
        const hours = reset ? Math.max(0, Math.ceil((reset.getTime() - Date.now()) / 3_600_000)) : 0;
        const countdown = hours >= 24
          ? locale.toLowerCase().startsWith('ru')
            ? `${Math.floor(hours / 24)} д ${hours % 24} ч`
            : gt('{days}d {hours}h', { days: Math.floor(hours / 24), hours: hours % 24 })
          : hours
            ? locale.toLowerCase().startsWith('ru') ? `${hours} ч` : gt('{hours}h', { hours })
            : text(locale, gt, '<1h', '<1 ч');
        return (
          <div className="hoh-usage__window" key={`${label}:${index}`}>
            <div className="hoh-usage__window-title">
              <span>{label}</span>
              <span><strong>{window.remainingPercent}%</strong> {text(locale, gt, 'left', 'осталось')}</span>
            </div>
            <div className="hoh-usage__track">
              <progress aria-label={`${title} ${label} ${text(locale, gt, 'remaining', 'осталось')}`} value={window.remainingPercent} max={100} />
              {pace !== null ? (
                <>
                  <span
                    className="hoh-usage__pace"
                    aria-hidden="true"
                    style={{ insetInlineStart: `clamp(2px, ${pace}%, calc(100% - 2px))` }}
                  />
                  <span className="sr-only">
                    {locale.toLowerCase().startsWith('ru')
                      ? `По времени осталось ${Math.round(pace)}% окна лимита.`
                      : gt('{percent}% of the limit window remains by time', { percent: Math.round(pace) })}
                  </span>
                </>
              ) : null}
              {reset ? (
                <span className="hoh-usage__reset" title={dateTime.format(reset)}>
                  <RotateCcwIcon aria-hidden />
                  <time aria-label={locale.toLowerCase().startsWith('ru')
                    ? `Сброс: ${dateTime.format(reset)}`
                    : gt('Resets {date}', { date: dateTime.format(reset) })} dateTime={reset.toISOString()}>{countdown}</time>
                </span>
              ) : null}
            </div>
          </div>
        );
      })}
      {provider.executor === 'codex' ? <CodexReset state={state} onRefresh={onRefreshCodex} /> : null}
    </section>
  );
}

export function UsageLimitsSection({ now, hiddenProviders }: { now: number; hiddenProviders: ReadonlySet<string> }) {
  const gt = useGT();
  const locale = useLocale();
  const timestampFormat = usePrimarySettings(settings => settings.timestampFormat);
  const dateTime = usageDateTimeFormat(locale, timestampFormat);
  const environment = usePrimaryEnvironment();
  const providersByEnvironment = useEnvironmentProviders();
  const codex = environment
    ? providersByEnvironment.get(environment.environmentId)?.find(provider => provider.driver === 'codex')
    : undefined;
  const [recheck, setRecheck] = useState(0);
  const [states, setStates] = useState<Record<Provider['executor'], ProviderState>>({
    codex: { status: 'loading' },
    claude: { status: 'loading' },
    kimi: { status: 'loading' },
    pi: { status: 'unavailable' },
  });
  const visibleExecutors = visibleUsageExecutors(hiddenProviders);
  const visible = visibleExecutors.flatMap(executor => {
    const provider = providers.find(candidate => candidate.executor === executor);
    return provider ? [provider] : [];
  });
  const visibleKey = visible.map(({ executor }) => executor).join(',');

  useEffect(() => {
    let current = true;
    const requestExecutors = usageLimitCheckExecutors(
      (visibleKey ? visibleKey.split(',') : []) as Provider['executor'][],
    );
    setStates(previous => {
      const next = { ...previous };
      for (const executor of requestExecutors) next[executor] = { ...next[executor], status: 'loading' };
      return next;
    });
    for (const executor of requestExecutors) {
      const request = executor === 'codex' && resetInFlight
        ? resetInFlight.then(({ limits }) => limits)
        : readLimits(executor);
      void request.then((result) => {
        if (!current) return;
        setStates((previous) => ({
          ...previous,
          [executor]: stateAfterCheck(previous[executor], result),
        }));
      });
    }
    return () => { current = false; };
  }, [now, recheck, visibleKey]);

  if (visible.length === 0) return <p className="text-sm text-muted-foreground">{text(locale, gt, 'Select a provider to see limits.', 'Выберите сервис, чтобы увидеть лимиты.')}</p>;
  return (
    <div className="hoh-usage">
      {visible.map((provider) => (
        <ProviderLimits
          key={provider.executor}
          provider={provider}
          state={states[provider.executor]}
          dateTime={dateTime}
          {...(provider.executor === 'codex' && environment && codex
            ? { codexSetup: { environmentId: environment.environmentId, provider: codex } }
            : {})}
          onRetry={() => setRecheck(value => value + 1)}
          onRefreshCodex={result => setStates(previous => ({
            ...previous,
            codex: stateAfterCheck(previous.codex, result),
          }))}
        />
      ))}
    </div>
  );
}
