// Главная окна HoH (HOH-41 В2б, раунд дизайна): приветствие с датой, запущенные агенты и их субагенты, «Done», «Needs your answer» над полем ввода T3.
// Подача — карточки (вариант A, выбор основателя): агент — карточка, субагенты — строки внутри неё, запросы ждут справа.
// Это не отдельный экран: vite.ts подставляет <HomeBody/> в пустой разговор T3 (ChatView, DraftHeroHeadline), так что поле ввода,
// чип модели с уровнями, Permissions, выбор проекта и отправка — настоящие, их. Здесь только содержимое над ними.
// Данные — то, что хост знает о разговорах (window.__HOH_HOME__, ui/src/hoh-host: host.home); блоков без данных нет.
import { scopeThreadRef } from '@t3tools/client-runtime/environment';
import { isAtomCommandInterrupted, squashAtomCommandFailure } from '@t3tools/client-runtime/state/runtime';
import { ArchiveIcon, CheckIcon, ChevronDownIcon, CoinsIcon, LayersIcon, ListTodoIcon, LoaderCircleIcon, PlayIcon, PlusIcon, XIcon } from 'lucide-react';
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type MouseEvent, type ReactNode } from 'react';
import { formatCount, formatTokens, formatUsd } from '@t3tools/shared/usageFormat';

import { ProviderDriverKind } from '@t3tools/contracts';
import { ClaudeAI, OpenAI } from '~/components/Icons';
import { ProviderInstanceIcon } from '~/components/chat/ProviderInstanceIcon';
import { FULL_ACCESS_LABELS, isFullAccessExecutor, type FullAccessExecutor, type HohExecutor } from '../../hoh-host/config';
import { T3AppIcon } from '~/components/T3AppIcon';
import { Button } from '~/components/ui/button';
import { stackedThreadToast, toastManager } from '~/components/ui/toast';
import { openCommandPalette } from '~/commandPaletteBus';
import { isConfirmDialogActive } from '~/confirmDialog';
import { useClientSettings } from '~/hooks/useSettings';
import { useLocale } from 'gt-react';
import { useThreadActions } from '~/hooks/useThreadActions';
import { newMessageId } from '~/lib/utils';
import { ensureLocalApi } from '~/localApi';
import { HOH_ENVIRONMENT_ID } from '../../hoh-host/config';
import { supportsHarnessTitle } from '../../hoh-host/chat-title';
import type { HomeAgent as Agent, HomeEntry } from '../../hoh-host/threads';
import { RenameChatTitleButton } from './ChatTitles';
import { HomeReviewCarousel } from './HomeReviewCarousel';
import { openQuickView, QuickViewDialog } from './QuickViewDialog';
import { actionErrorMessage, createActionFlight } from './home-action-flight';
import { reconcileDoneArchiveSelection } from './bulk-archive.logic.mjs';
import { useExternalUiCatalog } from './external-ui-sdk';
import { homeCardStatus, homeReviewEntries } from './home-review-queue';
import {
  getGroupAgentsByProject,
  groupEntriesByProject,
  subscribeGroupAgentsByProject,
  type ProjectGroup,
  updateProjectDisclosure,
} from './grouping';
import './home.css';
import { localized, localizedHomeError } from './locale';

type Entry = HomeEntry & { runner: HohExecutor };
interface Home {
  version(): number; subscribe(listener: () => void): () => void; entries(): HomeEntry[]; projectEntries(): HomeEntry[]; projectTitle(id: string): string; projectKey(id: string): string;
  retrySave(): boolean;
  entry(threadId: string): HomeEntry | null;
  answer(threadId: string, requestId: string, decision: 'accept' | 'decline'): Promise<void>;
  continue(threadId: string, turnOrdinal: number, messageId: string): Promise<boolean>;
  complete(threadId: string, turnOrdinal: number): Promise<boolean>;
}
const home = (): Home | undefined => (globalThis as { __HOH_HOME__?: Home }).__HOH_HOME__;

export function greeting(hour: number): string {
  return hour < 5 ? 'Good night' : hour < 12 ? 'Good morning' : hour < 18 ? 'Good afternoon' : 'Good evening';
}
/** The scratch project is an engine detail; cards name only projects the person chose. */
export function projectLabel(projectId: string, title: string): string | null {
  const label = title.trim();
  return projectId !== 'hoh-project' && label ? label : null;
}
const dateLabel = (date: Date) => date.toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' });
/** Title of the home without projects (NoProjectsHero.tsx, vite.ts): greeting and the date. */
export function Greeting() {
  const locale = useLocale();
  const date = new Date();
  const hour = date.getHours();
  const greetingText = localized(locale, greeting(hour), hour < 5 ? 'Доброй ночи' : hour < 12 ? 'Доброе утро' : hour < 18 ? 'Добрый день' : 'Добрый вечер');
  return <span className="hoh-home__greeting">{greetingText}<span className="mt-1 block text-sm font-normal text-muted-foreground">{date.toLocaleDateString(locale, { weekday: 'long', day: 'numeric', month: 'long' })}</span></span>;
}
export function elapsed(from: number, to: number): string {
  const minutes = Math.max(0, Math.floor((to - from) / 60_000));
  return minutes < 1 ? '<1 min' : minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}
// T3 titles a request by its kind (TimelinePendingApprovalRow.tsx) and shows the command or file itself as the detail.
const REQUEST_LABELS: Record<string, string> = {
  command: 'Command approval', 'file-change': 'File change approval', 'file-read': 'File read approval',
  permission: 'App permission approval', 'mcp-elicitation': 'App access approval',
};
export function requestLabel(request: { kind: string; requestKind: string | null }): string {
  return request.kind === 'question' ? 'Question' : REQUEST_LABELS[request.requestKind ?? ''] ?? 'Command approval';
}


interface View {
  host: Home | undefined; now: number; open(threadId: string): void; where(entry: Entry): string; projectKey(projectId: string): string;
  collapsedDone: ReadonlySet<string | null>;
  toggleDone(projectId: string | null): void;
  archiveDone(entries: Entry[], beforeArchive: (count: number) => void): Promise<void>;
}

/** The executor's mark from T3's own provider set. */
const runnerName: Record<HohExecutor, string> = { claude: 'Claude', codex: 'Codex', ...FULL_ACCESS_LABELS };
const runnerFor = (instance: unknown): HohExecutor => isFullAccessExecutor(instance) ? instance : instance === 'codex' ? 'codex' : 'claude';

const withRunner = (entry: HomeEntry): Entry => ({ ...entry, runner: runnerFor(entry.providerInstanceId) });

const ExternalMark = ({ runner }: { runner: FullAccessExecutor }) => <ProviderInstanceIcon driverKind={ProviderDriverKind.make(runner)} displayName={FULL_ACCESS_LABELS[runner]} showBadge={false} iconClassName="hoh-mark" />;
const Mark = ({ entry }: { entry: Entry }) => isFullAccessExecutor(entry.runner)
  ? <ExternalMark runner={entry.runner} />
  : entry.runner === 'codex'
    ? <OpenAI className="hoh-mark" role="img" aria-label="Codex" />
    : <ClaudeAI className="hoh-mark" role="img" aria-label="Claude" />;

function PartnershipMark({ entry }: { entry: Entry }) {
  return (
    <span className="hoh-card__partnership" role="img" aria-label={`Alexandrie + ${runnerName[entry.runner]}`}>
      <span className="hoh-card__emblem" aria-hidden><T3AppIcon /></span>
      <span className="hoh-card__union" aria-hidden><PlusIcon strokeWidth={2.5} /></span>
      <span className="hoh-card__worker" aria-hidden><Mark entry={entry} /></span>
    </span>
  );
}

function Steps({ entry }: { entry: Entry }) {
  const locale = useLocale();
  if (entry.steps.total === 0 || entry.canComplete) return null;
  const progress = localized(locale, `${entry.steps.done} of ${entry.steps.total} steps`, `${entry.steps.done} из ${entry.steps.total} шагов`);
  return (
    <span className="hoh-steps" data-waiting={entry.state === 'waiting' || undefined}>
      <span className="hoh-steps__bars" aria-hidden="true">
        {Array.from({ length: Math.min(entry.steps.total, 12) }, (_, index) => (
          <i key={index} data-done={index < entry.steps.done || undefined} data-open={index >= entry.steps.done || undefined} />
        ))}
      </span>
      <span className="hoh-steps__label">{progress}</span>
    </span>
  );
}
function StateDot({ state }: { state: Agent['state'] }) {
  return state === 'working' ? <span className="hoh-orbit" aria-hidden /> : state === 'done' ? <CheckIcon className="hoh-tick" aria-hidden /> : state === 'waiting' || state === 'interrupted' ? <span className="hoh-sub__state" aria-hidden>{state === 'waiting' ? '…' : 'Ⅱ'}</span> : <XIcon className="hoh-tick" data-failed="" aria-hidden />;
}
function Sub({ agent, now }: { agent: Agent; now: number }) {
  const locale = useLocale();
  const labels = {
    working: ['Working', 'Работает'],
    waiting: ['Waiting', 'Ожидает'],
    done: ['Done', 'Завершён'],
    failed: ['Failed', 'Ошибка'],
    interrupted: ['Interrupted', 'Прерван'],
  } as const;
  const [english, russian] = labels[agent.state];
  const status = localized(locale, english, russian);
  const report = agent.result?.trim() || null;
  const preview = report ? report.replace(/\s+/g, ' ').slice(0, 180) : null;
  return (
    <div className="hoh-sub" data-state={agent.state} title={[`${agent.kind}: ${agent.name}`, agent.currentStep].filter(Boolean).join('\n')}>
      <StateDot state={agent.state} />
      <span className="hoh-sub__copy">
        <span className="hoh-sub__name">{agent.name}</span>
        {agent.currentStep ? <span className="hoh-sub__step">{agent.currentStep}</span> : null}
        {report ? <details className="hoh-sub__report">
          <summary aria-label={`Read full report from ${agent.name}`}>{preview}{report.length > 180 ? '…' : ''} <span>Full report</span></summary>
          <pre tabIndex={0} aria-label={`Full report from ${agent.name}`}>{report}</pre>
        </details> : null}
      </span>
      <small>{agent.kind}</small>
      <small className="hoh-sub__status" role="status">{status}</small>
      <time>{elapsed(agent.startedAt, agent.doneAt ?? now)}</time>
    </div>
  );
}
/** What Claude asks, as T3 shows its request: the kind, the command or file itself, the chat's own Approve / Decline. */
function Ask({ entry, view }: { entry: Entry; view: View }) {
  const locale = useLocale();
  const request = entry.request!;
  const detailId = useId();
  const contextId = useId();
  const [expanded, setExpanded] = useState(false);
  const [sending, setSending] = useState<'accept' | 'decline' | null>(null);
  const [failure, setFailure] = useState<{ decision: 'accept' | 'decline'; message: string } | null>(null);
  const flight = useRef(createActionFlight());
  const sendDecision = async (decision: 'accept' | 'decline') => {
    if (!expanded || flight.current.active) return;
    setFailure(null);
    setSending(decision);
    try {
      const result = await flight.current.run(() => {
        if (!view.host) throw new Error('The chat host is not available. Try again.');
        return view.host.answer(entry.id, request.id, decision);
      });
      if (!result.started) return;
    } catch (error) {
      setFailure({
        decision,
        message: actionErrorMessage(error, 'The answer was not confirmed. Try again.'),
      });
    } finally {
      setSending(null);
    }
  };
  const requestName = request.kind === 'question' ? localized(locale, 'Question', 'Вопрос') : localized(locale, requestLabel(request), request.requestKind === 'file-change' ? 'Подтверждение изменения файла' : request.requestKind === 'file-read' ? 'Подтверждение чтения файла' : request.requestKind === 'permission' ? 'Разрешение приложения' : request.requestKind === 'mcp-elicitation' ? 'Доступ приложения' : 'Подтверждение команды');
  const decisionLabel = requestName.toLowerCase();
  return (
    <div className="hoh-ask__item">
      {entry.parentTitle ? <div className="hoh-ask__kind">{localized(locale, `Side chat of ${entry.parentTitle}`, `Боковой чат: ${entry.parentTitle}`)}</div> : null}
      <div className="hoh-ask__kind">{requestName}</div>
      <button
        type="button"
        className="hoh-ask__detail"
        aria-controls={detailId}
        aria-expanded={expanded}
        aria-describedby={detailId}
        aria-label={`${expanded ? localized(locale, 'Hide', 'Скрыть') : localized(locale, 'Show full', 'Показать полностью')} ${decisionLabel} ${localized(locale, 'details for', 'для')} ${entry.title}`}
        title={`${expanded ? localized(locale, 'Hide', 'Скрыть') : localized(locale, 'Show full', 'Показать полностью')} ${localized(locale, 'request details', 'сведения о запросе')}`}
        onClick={() => setExpanded((value) => !value)}
      >
        <code id={detailId} className="hoh-ask__text" data-approval-detail="complete" data-expanded={expanded || undefined}>
          {request.text || requestLabel(request)}
        </code>
      </button>
      {request.kind === 'approval' ? (
        <div className="hoh-ask__actions" aria-busy={sending !== null || undefined}>
          <span id={contextId} className="sr-only">Decision for {entry.title}: {requestLabel(request)}. Review the full request details before choosing.</span>
          <Button variant="outline" size="sm" aria-describedby={`${detailId} ${contextId}`} disabled={!expanded || sending !== null}
            onClick={() => void sendDecision('decline')}>
            {sending === 'decline' ? localized(locale, 'Declining…', 'Отклоняем…') : localized(locale, 'Decline', 'Отклонить')}
          </Button>
          <Button size="sm" aria-describedby={`${detailId} ${contextId}`} disabled={!expanded || sending !== null}
            onClick={() => void sendDecision('accept')}>
            {sending === 'accept' ? localized(locale, 'Allowing once…', 'Разрешаем один раз…') : localized(locale, 'Allow once', 'Разрешить один раз')}
          </Button>
          {sending ? <span className="hoh-ask__sending" role="status">{localized(locale, sending === 'accept' ? 'Sending your approval…' : 'Sending your decision to decline…', sending === 'accept' ? 'Отправляем подтверждение…' : 'Отправляем отказ…')}</span> : null}
          {failure ? <div className="hoh-ask__failure" role="alert">
            <span>{failure.message}</span>
            <Button type="button" variant="outline" size="sm" disabled={!expanded || sending !== null}
              onClick={() => void sendDecision(failure.decision)}>{localized(locale, `Retry ${failure.decision === 'accept' ? 'approval' : 'decline'}`, failure.decision === 'accept' ? 'Повторить подтверждение' : 'Повторить отказ')}</Button>
          </div> : null}
        </div>
      ) : (
        <div className="hoh-ask__actions"><Button variant="outline" size="sm" onClick={() => view.open(entry.id)}>{localized(locale, 'Answer in the thread', 'Ответить в чате')}</Button></div>
      )}
    </div>
  );
}
export function waitingLabel(entry: Pick<Entry, 'stopped' | 'interrupted' | 'canComplete'>): string {
  return entry.stopped ? 'Stopped' : entry.interrupted ? 'Interrupted' : entry.canComplete ? 'Ready for review' : 'Waiting for your answer';
}
type Complete = (entry: Entry, event: MouseEvent<HTMLButtonElement>) => void;
const CREATOR_STATES = { working: 'Working', ended: 'Inactive' };

function formatDoneTime(clock: Intl.DateTimeFormat, at: number): string {
  const date = new Date(at);
  return Number.isNaN(date.getTime()) ? date.toString() : clock.format(date);
}

function ContinueChatButton({ entry, host }: { entry: Entry; host: Home }) {
  const locale = useLocale();
  const [pending, setPending] = useState(false);
  const label = localized(locale, 'Continue chat', 'Продолжить чат');

  const send = async () => {
    if (pending) return;
    setPending(true);
    try {
      await host.continue(entry.id, entry.turnOrdinal, newMessageId());
    } catch (error) {
      toastManager.add({
        type: 'error',
        title: localized(locale, 'Could not continue the chat', 'Не удалось продолжить чат'),
        description: error instanceof Error ? error.message : undefined,
      });
    } finally {
      setPending(false);
    }
  };

  return (
    <Button className="hoh-card__continue" variant="ghost-muted" size="icon-xs"
      aria-label={`${label} · ${entry.title}`} title={label}
      aria-busy={pending || undefined} aria-disabled={pending || undefined}
      onClick={() => void send()}>
      {pending ? <LoaderCircleIcon aria-hidden className="motion-safe:animate-spin" /> : <PlayIcon aria-hidden />}
    </Button>
  );
}

function EntryCard({ entry, view, complete, grouped, archive, archiving, completionError, doneClock }: {
  entry: Entry; view: View; complete: Complete; grouped: boolean;
  archive?(entries: Entry[], event: MouseEvent<HTMLButtonElement>): void; archiving?: boolean;
  completionError?: string; doneClock?: Intl.DateTimeFormat;
}) {
  const locale = useLocale();
  const waiting = entry.state === 'waiting';
  const compact = !waiting && !entry.pluginCreator;
  const subagents = entry.agents.length > 0 ? (
    <div className="hoh-subs">
      <span className="hoh-subs__label">{localized(locale, 'Subagents', 'Субагенты')}</span>
      {entry.agents.map((agent) => <Sub key={agent.id} agent={agent} now={view.now} />)}
    </div>
  ) : null;
  const project = waiting && !grouped && !entry.pluginCreator ? projectLabel(entry.projectId, view.where(entry)) : null;
  const label = waiting
    ? localized(locale, waitingLabel(entry), entry.stopped ? 'Остановлен' : entry.interrupted ? 'Прерван' : entry.canComplete ? 'Готов к проверке' : 'Ожидает вашего ответа')
    : entry.failed ? localized(locale, 'Failed', 'Ошибка')
      : entry.pluginCreator && entry.state !== 'done' ? localized(locale, CREATOR_STATES[entry.state], entry.state === 'working' ? 'Работает' : 'Неактивен') : null;
  return (
    <article className={entry.pluginCreator ? 'hoh-card hoh-card--plugin-creator' : 'hoh-card'}
      data-state={entry.state} data-card-status={homeCardStatus(entry)} data-thread-id={entry.id}>
      <button type="button" className="hoh-card__open" aria-label={`Open ${entry.title}`} title={waiting ? undefined : entry.title} onClick={() => view.open(entry.id)} />
      {entry.pluginCreator ? <PartnershipMark entry={entry} /> : <Mark entry={entry} />}
      <span className="hoh-card__title">{entry.title}</span>
      {project ? <span className="hoh-card__where">{project}</span> : null}
      {compact ? null : subagents}
      {label ? (
        <span className="hoh-card__state">
          <b>{label}</b>
          {entry.canComplete ? <>
            <Button className="hoh-card__complete" variant="ghost-muted" size="micro" onClick={(event) => complete(entry, event)}><CheckIcon aria-hidden />{localized(locale, 'Mark done', 'Завершить')}</Button>
            {completionError ? <span className="hoh-card__complete-error" role="alert">
              {localizedHomeError(locale, completionError)}
              <Button type="button" variant="outline" size="sm" onClick={(event) => complete(entry, event)}>{localized(locale, 'Retry Mark done', 'Повторить завершение')}</Button>
            </span> : null}
          </> : null}
          {waiting || entry.state === 'working' ? <span className="hoh-card__elapsed">{elapsed(entry.startedAt, view.now)}</span> : null}
        </span>
      ) : null}
      {waiting || (entry.pluginCreator && entry.state === 'working') ? <Steps entry={entry} /> : null}
      {doneClock && entry.doneAt !== null ? <span className="hoh-card__time">{formatDoneTime(doneClock, entry.doneAt)}</span> : null}
      <div className="hoh-card__actions">
        {waiting && entry.canComplete && !entry.request && view.host ? <ContinueChatButton entry={entry} host={view.host} /> : null}
        {supportsHarnessTitle(entry.providerInstanceId) ? <RenameChatTitleButton className="hoh-card__rename" threadId={entry.id} title={entry.title} /> : null}
      </div>
      {archive ? (
        <Button className="hoh-card__archive" variant="ghost-muted" size="icon-xs"
          aria-label={`Archive ${entry.title}`} title="Archive chat" aria-disabled={archiving || undefined}
          onClick={(event) => archive([entry], event)}>
          <ArchiveIcon aria-hidden />
        </Button>
      ) : null}
      {compact ? subagents : null}
    </article>
  );
}

interface Completion {
  turnOrdinal: number;
  from: DOMRect;
  source: HTMLButtonElement;
  restoreFocus: boolean;
  preview: HTMLElement | null;
}

function AgentClusters({ entries, view, projectId = null, pluginCreator = false }: {
  entries: Entry[]; view: View; projectId?: string | null; pluginCreator?: boolean;
}) {
  const locale = useLocale();
  const root = useRef<HTMLDivElement>(null);
  const flights = useRef<HTMLDivElement>(null);
  const doneToggle = useRef<HTMLButtonElement>(null);
  const pending = useRef(new Map<string, Completion>());
  const [completionErrors, setCompletionErrors] = useState<Map<string, string>>(() => new Map());
  const doneId = useId();
  const [archiving, setArchiving] = useState(false);
  const expanded = pluginCreator || !view.collapsedDone.has(projectId);
  const done = entries.filter((entry) => entry.state === 'done').sort((a, b) => (b.doneAt ?? 0) - (a.doneAt ?? 0));
  const doneClock = !pluginCreator && done.length > 0
    ? new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' })
    : undefined;
  const sections = [
    { state: 'waiting', label: localized(locale, 'Waiting for you', 'Ожидают вас'), items: entries.filter((entry) => entry.state === 'waiting') },
    { state: 'working', label: localized(locale, 'Working', 'В работе'), items: entries.filter((entry) => entry.state === 'working') },
    { state: 'ended', label: localized(locale, 'Inactive', 'Неактивны'), items: entries.filter((entry) => entry.state === 'ended') },
    { state: 'done', label: localized(locale, 'Done', 'Завершены'), items: done },
  ];

  const archive = async (selected: Entry[], event: MouseEvent<HTMLButtonElement>) => {
    if (archiving) return;
    const source = event.currentTarget;
    const homeRoot = source.closest<HTMLElement>('.hoh-home');
    setArchiving(true);
    try {
      await view.archiveDone(selected, (count) => {
        if (document.activeElement !== source) return;
        const fallback = count < done.length ? doneToggle.current ?? homeRoot : homeRoot;
        fallback?.focus({ preventScroll: true });
      });
    } catch (error) {
      toastManager.add({ type: 'error', title: 'Could not archive chats', description: error instanceof Error ? error.message : undefined });
    } finally {
      setArchiving(false);
    }
  };

  const complete: Complete = (entry, event) => {
    const source = event.currentTarget;
    const card = source.closest<HTMLElement>('.hoh-card');
    if (!view.host || !card || pending.current.has(entry.id)) return;
    const restoreFocus = event.detail === 0;
    const homeRoot = pluginCreator && restoreFocus ? card.closest<HTMLElement>('[data-hoh-home-body]') : null;
    const animate = !pluginCreator && !matchMedia('(prefers-reduced-motion: reduce)').matches && typeof card.animate === 'function';
    const completion = {
      turnOrdinal: entry.turnOrdinal,
      from: card.getBoundingClientRect(),
      source,
      restoreFocus,
      preview: animate ? card.cloneNode(true) as HTMLElement : null,
    };
    pending.current.set(entry.id, completion);
    setCompletionErrors((previous) => {
      if (!previous.has(entry.id)) return previous;
      const next = new Map(previous);
      next.delete(entry.id);
      return next;
    });
    void view.host.complete(entry.id, entry.turnOrdinal).then((marked) => {
      // A stale click can be ignored by the host while the thread is loading.
      if (!marked && pending.current.get(entry.id) === completion) {
        pending.current.delete(entry.id);
        setCompletionErrors((previous) => new Map(previous).set(entry.id, 'Home could not confirm that this chat is ready to mark done. Review the chat and retry.'));
      }
      if (marked && homeRoot && (document.activeElement === document.body || document.activeElement === source)) {
        homeRoot.focus({ preventScroll: true });
      }
    }, (error: unknown) => {
      if (pending.current.get(entry.id) === completion) pending.current.delete(entry.id);
      setCompletionErrors((previous) => new Map(previous).set(entry.id,
        `Could not mark ${entry.title} done: ${actionErrorMessage(error, 'the host did not confirm the action')}`));
    });
  };

  useLayoutEffect(() => {
    const container = root.current;
    const layer = flights.current;
    if (!container || !layer || pending.current.size === 0) return;
    const cards = expanded ? Array.from(container.querySelectorAll<HTMLElement>('.hoh-card[data-state="done"]')) : [];
    for (const [id, completion] of pending.current) {
      const entry = entries.find((item) => item.id === id);
      if (entry?.turnOrdinal !== completion.turnOrdinal) {
        pending.current.delete(id);
        continue;
      }
      if (entry.state !== 'done') continue;
      pending.current.delete(id);
      const card = cards.find((node) => node.dataset.threadId === id);
      const target = card ?? doneToggle.current;
      if (!target) continue;
      const { from, source, restoreFocus, preview } = completion;
      const focusTarget = card?.querySelector<HTMLButtonElement>('.hoh-card__open') ?? doneToggle.current;
      if (restoreFocus && (document.activeElement === document.body || document.activeElement === source)) {
        focusTarget?.focus({ preventScroll: Boolean(preview) });
      }
      if (!preview) continue;

      // The real Done card takes its place in the new layout while the inert preview leaves the old one.
      const origin = layer.getBoundingClientRect();
      const to = target.getBoundingClientRect();
      preview.classList.add('hoh-card--completing');
      preview.removeAttribute('data-thread-id');
      preview.inert = true;
      const status = preview.querySelector('.hoh-card__state b');
      if (status) status.textContent = 'Done';
      Object.assign(preview.style, {
        left: `${from.left - origin.left}px`, top: `${from.top - origin.top}px`, width: `${from.width}px`, height: `${from.height}px`,
      });
      layer.append(preview);

      const x = to.left + (to.width - from.width) / 2 - from.left;
      const y = to.top + (to.height - from.height) / 2 - from.top;
      const scaleX = Math.min(1, to.width / from.width);
      const scaleY = Math.min(1, to.height / from.height);
      const motion = preview.animate([
        { offset: 0, transform: 'none', opacity: 1 },
        { offset: .22, transform: 'translateY(8px) rotate(-4deg)', opacity: 1 },
        { offset: .8, opacity: 1 },
        { offset: 1, transform: `translate(${x}px, ${y}px) rotate(12deg) scale(${scaleX}, ${scaleY})`, opacity: 0 },
      ], { duration: 580, easing: 'cubic-bezier(.3, 0, .2, 1)' });
      void motion.finished.then(() => {
        preview.remove();
        if (restoreFocus && focusTarget && document.activeElement === focusTarget) focusTarget.scrollIntoView({ block: 'nearest' });
      }, () => preview.remove());
      card?.animate([{ opacity: 0 }, { opacity: 1 }], { delay: 410, duration: 170, fill: 'backwards' });
    }
  }, [entries, expanded]);

  return (
    <div ref={root} className="hoh-agent-clusters" role={pluginCreator ? 'region' : undefined} aria-label={pluginCreator ? 'Plugin Creator' : undefined}>
      {pluginCreator ? (
        <div className="hoh-home__creator-cards">
          {entries.map((entry) => <EntryCard key={entry.id} entry={entry} view={view} complete={complete} grouped={false}
            completionError={completionErrors.get(entry.id)} />)}
        </div>
      ) : sections.filter(({ items }) => items.length > 0).map(({ state, label, items }) => (
        <section key={state} className="hoh-agent-cluster" data-cluster={state}>
          <header className="hoh-agent-cluster__heading">
            <h2 className="hoh-home__label">
              {state === 'done' ? (
                <button ref={doneToggle} type="button" className="hoh-agent-cluster__toggle" aria-expanded={expanded} aria-controls={doneId} onClick={() => view.toggleDone(projectId)}>
                  <ChevronDownIcon aria-hidden />{label} <span className="hoh-home__count">{items.length}</span>
                </button>
              ) : <>{label} <span className="hoh-home__count">{items.length}</span></>}
            </h2>
            {state === 'done' ? (
              <Button variant="ghost-muted" size="compact" aria-disabled={archiving || undefined}
                title={localized(locale, 'Archive all chats in this Done section', 'Архивировать все завершённые чаты')} onClick={(event) => void archive(items, event)}>
                <ArchiveIcon aria-hidden />{localized(locale, 'Archive all', 'Архивировать все')}
              </Button>
            ) : null}
          </header>
          <div
            id={state === 'done' ? doneId : undefined}
            hidden={state === 'done' && !expanded}
            className={`hoh-home__cards${state === 'waiting' ? '' : ' hoh-home__cards--compact'}`}
          >
            {items.map((entry) => (
              <EntryCard key={entry.id} entry={entry} view={view} complete={complete} grouped={projectId !== null}
                archive={state === 'done' ? archive : undefined} archiving={archiving}
                completionError={completionErrors.get(entry.id)}
                doneClock={state === 'done' ? doneClock : undefined} />
            ))}
          </div>
        </section>
      ))}
      <div ref={flights} className="hoh-agent-clusters__flights" aria-hidden="true" inert />
    </div>
  );
}

/** Cards: an agent is a card, its subagents are lines inside it; the request that waits for the person stands above them. */
function Cards({ entries, asking, creators, featured, view }: Lists) {
  const locale = useLocale();
  return (
    <div className="hoh-home__inner">
      <div className="hoh-home__main">
        <Head now={view.now} hasFeaturedReview={Boolean(featured)} busy={Boolean(featured) || entries.length + asking.length + creators.length > 0} />
        {featured}
        {creators.length > 0 ? <AgentClusters entries={creators} view={view} pluginCreator /> : null}
        {entries.length > 0 ? <AgentClusters entries={entries} view={view} /> : null}
      </div>
      {asking.length > 0 ? (
        <aside className="hoh-home__side">
          <div className="hoh-ask">
            <div className="hoh-ask__head"><span>{localized(locale, 'Needs your answer', 'Требуется ваш ответ')}</span><span className="hoh-ask__count">{asking.length}</span></div>
            {asking.map((entry) => (
              <div key={entry.request!.id} className="hoh-ask__block">
                <div className="hoh-ask__where"><span><Mark entry={entry} />{entry.title}</span><span>{elapsed(entry.startedAt, view.now)}</span></div>
                <Ask entry={entry} view={view} />
              </div>
            ))}
          </div>
        </aside>
      ) : null}
    </div>
  );
}

/** The disclosure follows its folder's rendered grid row, not the viewport. */
export function projectPanelInsertAfter(activeIndex: number, groupCount: number, columnCount: number): number {
  if (activeIndex < 0 || groupCount < 1) return -1;
  const columns = Math.max(1, Math.floor(columnCount));
  return Math.min(groupCount - 1, (Math.floor(activeIndex / columns) + 1) * columns - 1);
}

function Runners({ runners }: { runners: ProjectGroup<Entry>['runners'] }) {
  const visible = runners.slice(0, 3);
  return (
    <span className="hoh-project__runners" aria-label={`Runners: ${runners.join(', ')}`}>
      {visible.map((runner, index) => (
        <span key={`${runner}-${index}`} className="hoh-project__runner" title={runnerName[runner]}>
          {isFullAccessExecutor(runner) ? <ExternalMark runner={runner} /> : runner === 'codex' ? <OpenAI aria-hidden /> : <ClaudeAI aria-hidden />}
        </span>
      ))}
      {runners.length > visible.length ? <span className="hoh-project__runner-more">+{runners.length - visible.length}</span> : null}
    </span>
  );
}

function FolderStats({ entries }: { entries: Entry[] }) {
  const prompts: number[] = [];
  const context: number[] = [];
  const costs: number[] = [];
  for (const { projectStats } of entries) {
    if (!projectStats) continue;
    prompts.push(projectStats.prompts);
    if (projectStats.peakContextTokens !== undefined) context.push(projectStats.peakContextTokens);
    if (projectStats.reportedCostUsd !== undefined) costs.push(projectStats.reportedCostUsd);
  }
  const promptTotal = prompts.reduce((sum, value) => sum + value, 0);
  const peak = context.reduce((max, value) => Math.max(max, value), 0);
  const cost = costs.reduce((sum, value) => sum + value, 0);
  const costLabel = cost > 0 && cost < 0.01 ? '<$0.01' : formatUsd(cost);
  const coverage = (count: number) => `Recorded for ${formatCount(count)} of ${formatCount(entries.length)} chats shown in this project`;
  const stats = [
    { label: 'All Tasks', icon: ListTodoIcon, value: prompts.length ? formatTokens(promptTotal) : '—', detail: `Requests sent to agents. ${coverage(prompts.length)}` },
    { label: 'Summary Context', icon: LayersIcon, value: context.length ? formatTokens(peak) : '—', detail: context.length ? `Peak context: ${formatCount(peak)} tokens. ${coverage(context.length)}` : 'No context measurements recorded' },
    { label: 'Reported cost', icon: CoinsIcon, value: costs.length ? costLabel : '—', detail: costs.length ? `${costLabel} in provider-reported usage cost. ${coverage(costs.length)}` : 'No cost reported by the providers' },
  ];
  return (
    <span className="hoh-project__stats">
      {stats.map(({ label, icon: Icon, value, detail }) => (
        <span key={label} className="hoh-project__stat" title={detail}>
          <strong>{value}</strong>
          <small><Icon aria-hidden="true" />{label}</small>
        </span>
      ))}
    </span>
  );
}

function FolderCard({ group, expanded, setButton, onEnter, onLeave, onToggle }: {
  group: ProjectGroup<Entry>;
  expanded: boolean;
  setButton(node: HTMLButtonElement | null): void;
  onEnter(): void;
  onLeave(): void;
  onToggle(): void;
}) {
  const locale = useLocale();
  const detailsId = useId();
  const panelId = `hoh-project-agents-${group.id.replace(/[^a-zA-Z0-9_-]/g, '-')}`;
  const style = { '--hoh-project-color': `var(--hoh-project-color-${group.color})` } as CSSProperties;
  const count = group.totalChats ?? group.entries.length;
  const agentLabel = `${count} agent${count === 1 ? '' : 's'}`;
  const waitingCount = group.entries.filter((entry) => entry.state === 'waiting').length;
  const stateDetails = [
    [group.states.working, localized(locale, 'working', 'работают')],
    [group.states.waiting, localized(locale, 'waiting', 'ждут ответа')],
    [group.states.ready, localized(locale, 'ready for review', 'готовы к проверке')],
    [group.states.interrupted, localized(locale, 'interrupted', 'прерваны')],
    [group.states.stopped, localized(locale, 'stopped', 'остановлены')],
    [group.states.done, localized(locale, 'done', 'завершены')],
    [group.states.inactive, localized(locale, 'inactive', 'неактивны')],
  ].map(([value, label]) => `${value} ${label}`).join(', ');
  const runnerDetails = group.runners.map((runner) => runnerName[runner]).join(', ') || localized(locale, 'none', 'нет');
  const prompts = group.entries.flatMap((entry) => entry.projectStats ? [entry.projectStats.prompts] : []);
  const contexts = group.entries.flatMap((entry) => entry.projectStats?.peakContextTokens === undefined ? [] : [entry.projectStats.peakContextTokens]);
  const costs = group.entries.flatMap((entry) => entry.projectStats?.reportedCostUsd === undefined ? [] : [entry.projectStats.reportedCostUsd]);
  const costTotal = costs.reduce((sum, value) => sum + value, 0);
  const costLabel = costTotal > 0 && costTotal < 0.01 ? '<$0.01' : formatUsd(costTotal);
  const statDescription = [
    `${localized(locale, 'All Tasks', 'Все задачи')}: ${prompts.length ? formatTokens(prompts.reduce((sum, value) => sum + value, 0)) : '—'}. ${localized(locale, 'Requests sent to agents.', 'Запросы, отправленные исполнителям.')} ${localized(locale, `Recorded for ${formatCount(prompts.length)} of ${formatCount(group.entries.length)} chats shown in this project`, `Есть данные для ${formatCount(prompts.length)} из ${formatCount(group.entries.length)} показанных чатов проекта`)}.`,
    `${localized(locale, 'Summary Context', 'Контекст')}: ${contexts.length ? `${formatTokens(Math.max(...contexts))} ${localized(locale, 'peak', 'максимум')}` : '—'}. ${contexts.length ? localized(locale, `Peak context: ${formatCount(Math.max(...contexts))} tokens.`, `Максимальный размер контекста: ${formatCount(Math.max(...contexts))} токенов.`) : localized(locale, 'No context measurements recorded.', 'Измерения контекста не записаны.')} ${localized(locale, `Recorded for ${formatCount(contexts.length)} of ${formatCount(group.entries.length)} chats shown in this project`, `Есть данные для ${formatCount(contexts.length)} из ${formatCount(group.entries.length)} показанных чатов проекта`)}.`,
    `${localized(locale, 'Reported cost', 'Заявленная стоимость')}: ${costs.length ? costLabel : '—'}. ${costs.length ? localized(locale, 'Provider-reported usage cost.', 'Стоимость использования по данным сервиса.') : localized(locale, 'No cost reported by the providers.', 'Сервисы не сообщили стоимость.')} ${localized(locale, `Recorded for ${formatCount(costs.length)} of ${formatCount(group.entries.length)} chats shown in this project`, `Есть данные для ${formatCount(costs.length)} из ${formatCount(group.entries.length)} показанных чатов проекта`)}.`,
  ].join(' ');
  return (
    <button
      ref={setButton}
      type="button"
      className="hoh-project"
      data-color={group.color}
      data-waiting={group.waiting > 0 || undefined}
      data-working={(group.waiting === 0 && group.states.working > 0) || undefined}
      data-expanded={expanded || undefined}
      aria-label={`${group.title}, ${agentLabel}, ${waitingCount} ${localized(locale, 'waiting', 'ждут ответа')}`}
      aria-expanded={expanded}
      aria-controls={panelId}
      aria-describedby={detailsId}
      onClick={onToggle}
      onMouseEnter={onEnter}
      onMouseLeave={onLeave}
      style={style}
    >
      <span className="hoh-project__top">
        <span className="hoh-project__icon" aria-hidden><i /><b /><em /></span>
        <span aria-hidden="true"><FolderStats entries={group.entries} /></span>
      </span>
      <span className="hoh-project__heading">
        <span className="hoh-project__counts"><span>{agentLabel}</span><i /><span>{waitingCount} waiting</span></span>
        <span className="hoh-project__title">{group.title}</span>
      </span>
      <span className="hoh-project__actions">
        <span className="hoh-project__chip"><i />{group.waiting > 0 ? 'Needs answer' : group.states.working > 0 ? 'Active' : group.ready > 0 ? 'Ready for review' : group.states.interrupted > 0 ? 'Interrupted' : group.states.stopped > 0 ? 'Stopped' : group.states.done > 0 ? 'Done' : 'Inactive'}</span>
        <span className="hoh-project__more" aria-hidden>⋯</span>
      </span>
      <span className="hoh-project__footer">
        <span className="hoh-project__metric">
          <small>Agents</small>
          <span className="hoh-project__segments" aria-hidden="true">
            {group.states.working > 0 ? <i data-state="working" style={{ flexGrow: group.states.working }} /> : null}
            {group.states.waiting > 0 ? <i data-state="waiting" style={{ flexGrow: group.states.waiting }} /> : null}
            {group.states.ready > 0 ? <i data-state="ready" style={{ flexGrow: group.states.ready }} /> : null}
            {group.states.interrupted > 0 ? <i data-state="interrupted" style={{ flexGrow: group.states.interrupted }} /> : null}
            {group.states.stopped > 0 ? <i data-state="stopped" style={{ flexGrow: group.states.stopped }} /> : null}
            {group.states.done > 0 ? <i data-state="done" style={{ flexGrow: group.states.done }} /> : null}
            {group.states.inactive > 0 ? <i data-state="inactive" style={{ flexGrow: group.states.inactive }} /> : null}
          </span>
        </span>
        <span className="hoh-project__metric hoh-project__metric--runners"><small>Runners</small><span aria-hidden="true"><Runners runners={group.runners} /></span></span>
      </span>
      <span id={detailsId} className="sr-only">
        {localized(locale, 'Project statistics.', 'Статистика проекта.')} {statDescription} {localized(locale, 'Agent status distribution:', 'Распределение состояний исполнителей:')} {stateDetails}. {localized(locale, 'Runners:', 'Исполнители:')} {runnerDetails}.
      </span>
    </button>
  );
}

function ProjectFolders({ groups, view }: { groups: ProjectGroup<Entry>[]; view: View }) {
  const [disclosure, setDisclosure] = useState({ hovered: null as string | null, pinned: null as string | null });
  const [columnCount, setColumnCount] = useState(1);
  const grid = useRef<HTMLDivElement>(null);
  const buttons = useRef(new Map<string, HTMLButtonElement>());
  const panel = useRef<HTMLDivElement>(null);
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const openId = disclosure.pinned ?? disclosure.hovered;
  const openGroup = groups.find((group) => group.id === openId) ?? null;
  const openGroupId = openGroup?.id ?? null;
  const groupLayoutKey = groups.map((group) => group.id).join('\u0000');
  const openIndex = openGroup ? groups.indexOf(openGroup) : -1;
  const panelAfter = projectPanelInsertAfter(openIndex, groups.length, columnCount);

  const cancelClose = () => { if (closeTimer.current) clearTimeout(closeTimer.current); closeTimer.current = null; };
  const enter = (id: string) => { cancelClose(); setDisclosure((state) => updateProjectDisclosure(state, { type: 'hover', id })); };
  const leave = () => {
    cancelClose();
    if (isConfirmDialogActive()) return;
    if (disclosure.pinned === null) closeTimer.current = setTimeout(() => setDisclosure((state) => updateProjectDisclosure(state, { type: 'leave' })), 180);
  };

  useEffect(() => () => cancelClose(), []);
  useEffect(() => {
    if (openId && !openGroupId) setDisclosure((state) => updateProjectDisclosure(state, { type: 'close' }));
  }, [openId, openGroupId]);
  useLayoutEffect(() => {
    const node = grid.current;
    if (!node) return;
    const update = () => {
      const renderedColumns = getComputedStyle(node).gridTemplateColumns.replace(/\[[^\]]*\]/g, ' ').split(/\s+/).filter(Boolean).length;
      setColumnCount(Math.max(1, renderedColumns));
    };
    update();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(update);
    observer?.observe(node);
    window.addEventListener('resize', update);
    return () => { observer?.disconnect(); window.removeEventListener('resize', update); };
  }, [groupLayoutKey]);
  useEffect(() => {
    if (!openGroupId) return;
    const frame = requestAnimationFrame(() => {
      const disclosurePanel = panel.current;
      const scroller = disclosurePanel?.closest<HTMLElement>('.hoh-home');
      if (!disclosurePanel || !scroller) return;
      const panelRect = disclosurePanel.getBoundingClientRect();
      const scrollerRect = scroller.getBoundingClientRect();
      const behavior: ScrollBehavior = window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'instant' : 'smooth';
      if (panelRect.bottom > scrollerRect.bottom) scroller.scrollTo({ top: scroller.scrollTop + panelRect.bottom - scrollerRect.bottom + 8, behavior });
      else if (panelRect.top < scrollerRect.top) scroller.scrollTo({ top: scroller.scrollTop - (scrollerRect.top - panelRect.top) - 8, behavior });
    });
    return () => cancelAnimationFrame(frame);
  }, [openGroupId, panelAfter]);
  useEffect(() => {
    if (!openId) return;
    const close = (event: PointerEvent) => {
      if (isConfirmDialogActive()) return;
      const target = event.target;
      if (!(target instanceof Node) || panel.current?.contains(target) || [...buttons.current.values()].some((button) => button.contains(target))) return;
      setDisclosure((state) => updateProjectDisclosure(state, { type: 'close' }));
    };
    const escape = (event: KeyboardEvent) => {
      if (isConfirmDialogActive()) return;
      if (event.key !== 'Escape') return;
      const trigger = buttons.current.get(openId);
      setDisclosure((state) => updateProjectDisclosure(state, { type: 'close' })); trigger?.focus();
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', escape);
    return () => { document.removeEventListener('pointerdown', close); document.removeEventListener('keydown', escape); };
  }, [openId]);

  return (
    <div ref={grid} className="hoh-projects">
      {groups.flatMap((group, index) => {
        const items: React.ReactNode[] = [
          <FolderCard
            key={`folder-${group.id}`}
            group={group}
            expanded={openId === group.id}
            setButton={(node) => { if (node) buttons.current.set(group.id, node); else buttons.current.delete(group.id); }}
            onEnter={() => enter(group.id)}
            onLeave={leave}
            onToggle={() => {
              cancelClose();
              setDisclosure((state) => updateProjectDisclosure(state, { type: 'toggle', id: group.id }));
            }}
          />,
        ];
        if (openGroup && index === panelAfter) items.push(
          <div
            key={`panel-${openGroup.id}`}
            ref={panel}
            id={`hoh-project-agents-${openGroup.id.replace(/[^a-zA-Z0-9_-]/g, '-')}`}
            className="hoh-project-popover"
            data-project={openGroup.id}
            role="region"
            aria-label={`${openGroup.title} agents`}
            onMouseEnter={cancelClose}
            onMouseLeave={leave}
          >
            <div className="hoh-project-popover__head"><span>{openGroup.title}</span><small>{openGroup.totalChats ?? openGroup.entries.length} agent{(openGroup.totalChats ?? openGroup.entries.length) === 1 ? '' : 's'}</small></div>
            <AgentClusters entries={openGroup.entries} view={view} projectId={openGroup.id} />
          </div>,
        );
        return items;
      })}
    </div>
  );
}

function GroupedCards({ entries, asking, creators, featured, view, projectEntries }: Lists) {
  const locale = useLocale();
  const groups = groupEntriesByProject(
    projectEntries,
    (projectId) => view.host?.projectTitle(projectId) ?? 'No project',
    view.projectKey,
  );
  return (
    <div className="hoh-home__inner">
      <div className="hoh-home__main">
        <Head now={view.now} hasFeaturedReview={Boolean(featured)} busy={Boolean(featured) || entries.length + asking.length + creators.length > 0} />
        {featured}
        {creators.length > 0 ? <AgentClusters entries={creators} view={view} pluginCreator /> : null}
        {groups.length > 0 ? (
          <section>
            <h2 className="hoh-home__label">{localized(locale, 'Projects', 'Проекты')} <span className="hoh-home__count">{groups.length}</span></h2>
            <ProjectFolders groups={groups} view={view} />
          </section>
        ) : null}
      </div>
      {asking.length > 0 ? (
        <aside className="hoh-home__side">
          <div className="hoh-ask">
            <div className="hoh-ask__head"><span>{localized(locale, 'Needs your answer', 'Требуется ваш ответ')}</span><span className="hoh-ask__count">{asking.length}</span></div>
            {asking.map((entry) => (
              <div key={entry.request!.id} className="hoh-ask__block">
                <div className="hoh-ask__where"><span><Mark entry={entry} />{entry.title}</span><span>{elapsed(entry.startedAt, view.now)}</span></div>
                <Ask entry={entry} view={view} />
              </div>
            ))}
          </div>
        </aside>
      ) : null}
    </div>
  );
}

interface Lists { entries: Entry[]; asking: Entry[]; creators: Entry[]; projectEntries: Entry[]; view: View; featured?: ReactNode }
function Head({ now, busy, hasFeaturedReview }: { now: number; busy: boolean; hasFeaturedReview: boolean }) {
  const locale = useLocale();
  const date = new Date(now);
  const hour = date.getHours();
  return (
    <div className="hoh-home__head">
      <h1>{localized(locale, greeting(hour), hour < 5 ? 'Доброй ночи' : hour < 12 ? 'Доброе утро' : hour < 18 ? 'Добрый день' : 'Добрый вечер')}</h1>
      <div className="hoh-home__date">{date.toLocaleDateString(locale, { weekday: 'long', day: 'numeric', month: 'long' })}</div>
      {busy ? <Button size="sm" variant="outline" className="hoh-home__add-project" onClick={() => openCommandPalette({ open: 'add-project' })}>
        {hasFeaturedReview ? <PlusIcon aria-hidden /> : null}{localized(locale, 'Add project', 'Добавить проект')}
      </Button> : null}
    </div>
  );
}

export function HomeBody() {
  const host = home();
  const locale = useLocale();
  const { archiveThread, pinThread, confirmAndUnpinThread } = useThreadActions();
  const { catalog } = useExternalUiCatalog();
  const carousel = catalog?.packages.find(item => item.homeReviewCarousel)?.homeReviewCarousel;
  const confirmThreadArchive = useClientSettings((settings) => settings.confirmThreadArchive);
  // One snapshot per change of any chat; entries are read after it.
  const version = useSyncExternalStore(host?.subscribe ?? (() => () => {}), host?.version ?? (() => 0));
  const grouped = useSyncExternalStore(subscribeGroupAgentsByProject, getGroupAgentsByProject, () => false);
  const [collapsedDone, setCollapsedDone] = useState(() => new Set<string | null>());
  const [, tick] = useState(0);
  useEffect(() => { const timer = setInterval(() => tick((n) => n + 1), 15_000); return () => clearInterval(timer); }, []);
  const now = Date.now();
  const today = new Date(now).toDateString();
  const entries = useMemo(() => (host?.entries() ?? []).map(withRunner), [host, version]);
  const hasCarousel = carousel !== undefined;
  const projectEntries = useMemo(() =>
    (grouped || hasCarousel ? (host?.projectEntries() ?? []).map(withRunner) : [])
      .filter(entry => hasCarousel || entry.parentTitle === undefined),
  [grouped, hasCarousel, host, version]);
  const review = useMemo(() => hasCarousel ? homeReviewEntries(projectEntries) : [], [hasCarousel, projectEntries]);
  const pinned = useMemo(() => hasCarousel ? projectEntries.filter(entry => entry.pinnedAt != null)
    .sort((left, right) => (right.pinnedAt ?? 0) - (left.pinnedAt ?? 0) || left.id.localeCompare(right.id)) : [],
  [hasCarousel, projectEntries]);
  const featuredIds = useMemo(() => new Set([...review, ...pinned].map(entry => entry.id)), [review, pinned]);
  const visible = useMemo(() => entries.filter((entry) =>
    !featuredIds.has(entry.id) && (entry.state === 'working' || entry.state === 'waiting' || entry.failed ||
    (entry.state === 'done' && entry.doneAt !== null && new Date(entry.doneAt).toDateString() === today)),
  ).sort((a, b) => b.startedAt - a.startedAt), [entries, featuredIds, today]);
  const asking = entries.filter(entry => entry.request && !featuredIds.has(entry.id));
  const view: View = {
    host, now, collapsedDone,
    open: openQuickView,
    where: (entry) => host?.projectTitle(entry.projectId) ?? '',
    projectKey: (projectId) => host?.projectKey(projectId) ?? projectId,
    archiveDone: async (selected, beforeArchive) => {
      if (!host) return;
      if (confirmThreadArchive) {
        const prompt = selected.length === 1
          ? `Archive chat "${selected[0].title}"?`
          : `Archive all ${selected.length} chats in this Done section?`;
        if (!(await ensureLocalApi().dialogs.confirm(prompt))) return;
      }
      const currentDone = selected.flatMap(({ id }) => {
        const current = host.entry(id);
        return current?.state === 'done' ? [current] : [];
      });
      const { unchanged: eligible, changed } = reconcileDoneArchiveSelection(selected, currentDone);
      beforeArchive(eligible.length);
      const outcomes = await Promise.all(eligible.map(async (entry) => {
        try {
          const result = await archiveThread(scopeThreadRef(HOH_ENVIRONMENT_ID, entry.id));
          if (result._tag === 'Failure') {
            const error = isAtomCommandInterrupted(result) ? undefined : squashAtomCommandFailure(result);
            return { ok: false as const, title: entry.title, message: error instanceof Error ? error.message : undefined };
          }
          return { ok: true as const, title: entry.title };
        } catch (error) {
          return { ok: false as const, title: entry.title, message: error instanceof Error ? error.message : undefined };
        }
      }));
      const archived = outcomes.filter((outcome) => outcome.ok).length;
      const failed = outcomes.length - archived;
      const skipped = changed + failed;
      if (skipped > 0) {
        const failures = outcomes.filter((outcome) => !outcome.ok);
        toastManager.add(stackedThreadToast({
          type: failed > 0 ? 'error' : 'info',
          title: localized(locale, `Archived ${archived} of ${selected.length} chats`, `Архивировано ${archived} из ${selected.length} чатов`),
          description: [
            localized(locale,
              `${changed} skipped because their Done state changed${failed ? `; ${failed} archive${failed === 1 ? '' : 's'} failed` : ''}.`,
              `${changed} пропущено: состояние «Завершено» изменилось${failed ? `; не удалось архивировать: ${failed}` : ''}.`),
            ...failures.slice(0, 3).map((outcome) => `${outcome.title}: ${outcome.message ?? 'Could not archive chat.'}`),
          ].join(' '),
        }));
      } else {
        toastManager.add({
          type: 'success',
          title: localized(locale, `Archived ${archived} of ${selected.length} chats`, `Архивировано ${archived} из ${selected.length} чатов`),
          description: localized(locale, '0 skipped.', 'Пропущено: 0.'),
        });
      }
    },
    toggleDone: (projectId) => setCollapsedDone((previous) => {
      const next = new Set(previous);
      if (next.has(projectId)) next.delete(projectId); else next.add(projectId);
      return next;
    }),
  };
  const remainingProjects = grouped ? projectEntries.filter(entry => !featuredIds.has(entry.id)) : [];
  const creators = (grouped ? remainingProjects : visible)
    .filter((entry) => entry.pluginCreator && entry.state !== 'done')
    .sort((a, b) => b.startedAt - a.startedAt);
  const lists = {
    entries: visible.filter((entry) => !entry.pluginCreator),
    asking, creators, view,
    projectEntries: remainingProjects.filter((entry) => !entry.pluginCreator),
    featured: carousel && host && (review.length > 0 || pinned.length > 0) ? (
      <HomeReviewCarousel title={carousel.title} waiting={review} pinned={pinned}
        mark={(entry) => entry.pluginCreator ? <PartnershipMark entry={entry} /> : <Mark entry={entry} />}
        label={entry => entry.state === 'waiting'
          ? entry.request?.kind === 'approval' ? 'Waiting for approval' : waitingLabel(entry)
          : entry.failed ? 'Failed' : { working: 'Working', done: 'Done', ended: 'Inactive' }[entry.state]}
        elapsed={from => elapsed(from, now)} complete={host.complete}
        pin={async (entry, pinned) => {
          const target = scopeThreadRef(HOH_ENVIRONMENT_ID, entry.id);
          const result = await (pinned ? pinThread(target) : confirmAndUnpinThread(target));
          if (result._tag === 'Failure' && !isAtomCommandInterrupted(result)) throw squashAtomCommandFailure(result);
        }} />
    ) : undefined,
  };
  const busy = Boolean(lists.featured) || lists.entries.length + asking.length + creators.length + lists.projectEntries.length > 0;
  return (
    <div className="hoh-home" data-hoh-home-body="" data-hoh-home-review={carousel ? '' : undefined} data-busy={busy || undefined} tabIndex={-1}>
      {grouped ? <GroupedCards {...lists} /> : <Cards {...lists} />}
      <QuickViewDialog reviewActions={Boolean(carousel)} />
    </div>
  );
}
