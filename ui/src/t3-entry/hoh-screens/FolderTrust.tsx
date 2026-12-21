import { useCallback, useEffect, useRef, useState } from 'react';
import { useLocale } from 'gt-react';
import { folderTrustView, isKnownAbsoluteFolder } from './folder-trust-view.mjs';
import { localized } from './locale';
import { hostFailure } from '../../hoh-host/errors';
import type { HohEngineLike } from '../host';
import { readAppliedTrust, writeAppliedTrust } from './folder-trust-record.mjs';

declare global { interface Window { __HOH_TRUST_ENGINE__?: HohEngineLike } }

type Trust = { cwd: string; executor: string; trusted: boolean; changed: boolean; isolated?: boolean; running?: boolean; applied?: boolean };
type FolderStatus = { cwd: string; rootIdentity: { device: string; inode: string }; changed: boolean };

function trustDescription(locale: string, value: string): string {
  if (!locale.toLowerCase().startsWith('ru')) return value;
  return value
    .replace('Project settings in this folder (Claude and Codex): active', 'Настройки проекта в этой папке (Claude и Codex): активны')
    .replace('Project settings in this folder (Claude and Codex) will be enabled from the next message', 'Настройки проекта в этой папке (Claude и Codex) будут включены со следующего сообщения')
    .replace('Project settings in this folder (Claude and Codex): inactive', 'Настройки проекта в этой папке (Claude и Codex): неактивны')
    .replace(' — inactive from the next turn', ' — неактивны со следующего хода')
    .replace(' — not trusted', ' — доверие не предоставлено')
    .replace(' — settings changed; trust again?', ' — настройки изменились; доверять снова?')
    .replace(' — revoke after this conversation finishes', ' — отключить доверие можно после завершения разговора');
}

/** The approval itself is provided by the native host, not by this page. */
export function FolderTrust({ threadId, fallbackCwd, isServerThread, onWorkingDirectory }: {
  threadId: string;
  fallbackCwd: string | null;
  isServerThread: boolean;
  onWorkingDirectory?(cwd: string): void;
}) {
  const locale = useLocale();
  const t = (english: string, russian: string) => localized(locale, english, russian);
  const [state, setState] = useState<Trust | null>(null);
  const [busy, setBusy] = useState(false);
  const [folderUnknown, setFolderUnknown] = useState(false);
  const [changedNotice, setChangedNotice] = useState(false);
  const [folderChanged, setFolderChanged] = useState<FolderStatus | null>(null);
  const [rebindError, setRebindError] = useState<string | null>(null);
  const [trustError, setTrustError] = useState('');
  const [statusState, setStatusState] = useState<'loading' | 'ready' | 'error'>('loading');
  const generation = useRef(0);
  const refreshing = useRef(false);
  const refreshQueued = useRef(false);
  const refresh = useCallback(async function refresh() {
    if (refreshing.current) { refreshQueued.current = true; return; }
    refreshing.current = true;
    const current = ++generation.current;
    const update = (value: Trust | null) => { if (current === generation.current) { setState(value); if (value) setFolderUnknown(false); } };
    try {
      const engine = window.__HOH_TRUST_ENGINE__;
      if (!engine) { setStatusState('error'); return; }
      let cwd = fallbackCwd;
      let directoryCwd: string | undefined;
      if (isServerThread) {
        try {
          const folder = await engine.request('session/working-directory/status', { sessionId: threadId }) as FolderStatus;
          if (current !== generation.current) return;
          directoryCwd = folder.cwd;
          if (isKnownAbsoluteFolder(folder.cwd)) {
            cwd = folder.cwd;
            onWorkingDirectory?.(folder.cwd);
          }
          setFolderChanged(folder.changed ? folder : null);
          if (folder.changed) { update(null); return; }
        } catch { /* Older engines only provide the directory. */ }
      }
      let access = await engine.request('hoh/executor/access/get', isServerThread
        ? { executor: 'claude', sessionId: threadId }
        : { executor: 'claude' }) as { session?: { executor?: string | null; running?: string | null }; selected?: { executor?: string | null }; effective?: { flags?: string[] } };
      const executor = isServerThread ? access.session?.executor : access.selected?.executor;
      if (executor !== 'claude' && executor !== 'codex') { update(null); if (current === generation.current) setStatusState('ready'); return; }
      if (executor === 'codex') {
        access = await engine.request('hoh/executor/access/get', isServerThread
          ? { executor, sessionId: threadId } : { executor }) as typeof access;
      }
      if (isServerThread && !directoryCwd) try {
        const directory = await engine.request('session/working-directory/get', { sessionId: threadId }) as { cwd?: string };
        if (current !== generation.current) return;
        cwd = directory.cwd || cwd;
        if (directory.cwd && isKnownAbsoluteFolder(directory.cwd)) onWorkingDirectory?.(directory.cwd);
      } catch { /* Use the project folder until the session directory is available. */ }
      // A placeholder such as ~/Documents/HoH is not an authoritative engine folder.
      if (!isKnownAbsoluteFolder(cwd)) { update(null); if (current === generation.current) { setFolderUnknown(true); setStatusState('ready'); } return; }
      const result = await engine.request('hoh/executor/trust/get', { executor, cwd }) as Trust;
      if (current !== generation.current) return;
      const flags = access.effective?.flags ?? [];
      const sources = flags.indexOf('--setting-sources');
      const isolated = sources >= 0 && flags[sources + 1] === '';
      const running = !!access.session?.running;
      const selectedSources = sources >= 0 ? flags[sources + 1]?.split(',') ?? [] : [];
      const liveApplied = running && (executor === 'codex' ? flags.includes('project-trust=trusted') : selectedSources.includes('user') && selectedSources.includes('project') && selectedSources.includes('local'));
      let applied = liveApplied;
      if (isServerThread) try {
        const saved = readAppliedTrust(window.localStorage, threadId);
        if (!result.trusted || result.changed || isolated) {
          if (saved) writeAppliedTrust(window.localStorage, threadId, null);
        } else if (liveApplied) {
          if (saved?.cwd !== cwd || saved.executor !== executor) writeAppliedTrust(window.localStorage, threadId, { cwd, executor });
        } else if (!running && saved?.cwd === cwd && saved.executor === executor) {
          applied = true;
        }
      } catch { /* Storage is optional; never claim a prior launch without evidence. */ }
      if (result.changed && current === generation.current) setChangedNotice(true);
      update({ ...result, isolated, running, applied });
      if (current === generation.current) setStatusState('ready');
    } catch { update(null); if (current === generation.current) setStatusState('error'); }
    finally {
      if (current === generation.current) {
        refreshing.current = false;
        if (refreshQueued.current) {
          refreshQueued.current = false;
          void refresh();
        }
      }
    }
  }, [threadId, fallbackCwd, isServerThread, onWorkingDirectory]);
  // Remote clients have no native trust engine. Folder settings stay on the host.
  const remote = Boolean(document.documentElement.dataset.atelierLan);
  useEffect(() => {
    if (remote) return;
    setState(null);
    setFolderUnknown(false);
    setChangedNotice(false);
    setFolderChanged(null);
    setRebindError(null);
    setTrustError('');
    setStatusState('loading');
    void refresh();
    const timer = window.setInterval(() => void refresh(), 5000);
    window.addEventListener('focus', refresh);
    let stopped = false;
    let unsubscribe: (() => void) | undefined;
    void window.__HOH_TRUST_ENGINE__?.subscribe?.(event => {
      if (event.method === 'session.event' && event.params?.sessionId === threadId) {
        if (event.params?.event?.type === 'plugin:external-harness/folder-trust-changed') { setChangedNotice(true); void refresh(); }
        if (event.params?.event?.type === 'plugin:external-harness/launch' || event.params?.event?.type === 'working-directory/change') void refresh();
      }
    }).then(off => { if (stopped) off(); else unsubscribe = off; }).catch(() => {});
    return () => { stopped = true; unsubscribe?.(); generation.current++; refreshing.current = false; refreshQueued.current = false; window.clearInterval(timer); window.removeEventListener('focus', refresh); };
  }, [refresh, remote]);
  if (remote) return null;
  if (folderChanged) return <span data-hoh-folder-trust className="inline-flex min-w-0 items-center gap-1 text-xs text-muted-foreground">
    <span className="hoh-folder-trust__text">{t('The folder for this chat has changed:', 'Папка чата изменилась:')} {folderChanged.cwd}. {t('A separate confirmation will open before rebinding.', 'Перед перепривязкой появится отдельный запрос подтверждения.')}</span>
    <details className="hoh-folder-trust__details">
      <summary>{t('Separate confirmation required', 'Требуется отдельное подтверждение')}</summary>
      <span>{t('The folder for this chat has changed:', 'Папка чата изменилась:')} {folderChanged.cwd}. {t('A separate confirmation will open before rebinding.', 'Перед перепривязкой появится отдельный запрос подтверждения.')}</span>
    </details>
    <button type="button" disabled={busy} className="underline hover:text-foreground" onClick={async () => {
      const engine = window.__HOH_TRUST_ENGINE__;
      if (!engine) return;
      setBusy(true); setRebindError(null);
      try {
        await engine.request('session/working-directory/rebind', { sessionId: threadId, path: folderChanged.cwd, rootIdentity: folderChanged.rootIdentity });
        setFolderChanged(null);
      } catch (failure) {
        setRebindError(hostFailure(failure).code || 'unknown');
      }
      finally { setBusy(false); void refresh(); }
    }} aria-label={rebindError
      ? t('Retry folder rebind; a separate confirmation is required', 'Повторить перепривязку папки; потребуется отдельное подтверждение')
      : t('Request folder rebind; a separate confirmation is required', 'Запросить перепривязку папки; потребуется отдельное подтверждение')
    }>{rebindError ? t('Retry rebind…', 'Повторить перепривязку…') : t('Request rebind…', 'Запросить перепривязку…')}</button>
    {rebindError && <span role="alert">{
      rebindError === 'rejected' ? t('You declined the folder change. Retry to open a new confirmation.', 'Вы отклонили изменение папки. Повторите запрос, чтобы открыть новое подтверждение.')
        : rebindError === 'expired' ? t('The confirmation expired. Retry to open it again.', 'Время подтверждения истекло. Повторите запрос, чтобы открыть его снова.')
        : rebindError === 'folder-changed' ? t('The folder changed while you were confirming. Review the current path before retrying.', 'Папка изменилась во время подтверждения. Перед повтором проверьте текущий путь.')
        : rebindError === 'connecting' ? t('Atelier is reconnecting. Wait a moment, then retry.', 'Atelier восстанавливает соединение. Подождите немного и повторите запрос.')
        : t('Atelier could not rebind the folder. Check that the folder is accessible, then retry.', 'Atelier не удалось перепривязать папку. Проверьте, что папка доступна, и повторите запрос.')
    }</span>}
  </span>;
  if (!state) {
    if (statusState === 'loading') return <span data-hoh-folder-trust className="text-xs text-muted-foreground" role="status">{t('Checking folder trust…', 'Проверяем доверие к папке…')}</span>;
    if (statusState === 'error') return <span data-hoh-folder-trust className="inline-flex min-w-0 items-center gap-1 text-xs text-muted-foreground" role="status"><span className="hoh-folder-trust__text">{t('Folder trust status is unknown.', 'Не удалось определить статус доверия к папке.')}</span><details className="hoh-folder-trust__details"><summary>{t('Folder status unknown', 'Статус папки неизвестен')}</summary><span>{t('Folder trust status is unknown.', 'Не удалось определить статус доверия к папке.')}</span></details><button type="button" className="underline hover:text-foreground" onClick={() => void refresh()}>{t('Retry', 'Повторить')}</button></span>;
    return folderUnknown ? <span data-hoh-folder-trust className="text-xs text-muted-foreground">{t('Project settings in this folder: unknown', 'Настройки проекта в этой папке: неизвестно')}</span> : null;
  }
  const view = folderTrustView({ running: state.running ?? false, applied: state.applied ?? false, trusted: state.trusted, isolated: state.isolated ?? false, changed: changedNotice });
  return <span data-hoh-folder-trust className="inline-flex min-w-0 items-center gap-1 text-xs text-muted-foreground">
    <span className="hoh-folder-trust__text">{trustDescription(locale, view.text)}</span>
    <details className="hoh-folder-trust__details"><summary>{state.trusted ? t('Folder trust active', 'Доверие к папке включено') : t('Folder trust inactive', 'Доверие к папке выключено')}</summary><span>{trustDescription(locale, view.text)}</span></details>
    {(view.canTrust || state.trusted) && <button type="button" disabled={busy || (state.trusted && !view.canRevoke)} className="underline hover:text-foreground disabled:cursor-not-allowed disabled:opacity-70" onClick={async () => {
      if (busy || (state.trusted && !view.canRevoke)) return;
      const engine = window.__HOH_TRUST_ENGINE__;
      if (!engine) return;
      setBusy(true); setTrustError('');
      try { await engine.request('hoh/executor/trust/set', { executor: state.executor, cwd: state.cwd, trust: !state.trusted }); if (isServerThread) { try { writeAppliedTrust(window.localStorage, threadId, null); } catch { /* Storage is optional. */ } } setChangedNotice(false); }
      catch (error) {
        if (error && typeof error === 'object' && 'code' in error && error.code === 'trust-revoke-busy')
          setTrustError(t('Wait for the conversation to finish before revoking folder trust.', 'Дождитесь завершения разговора, прежде чем отключать доверие к папке.'));
        else setTrustError(error instanceof Error && error.message.trim() ? `${t('Could not update folder trust:', 'Не удалось изменить доверие к папке:')} ${error.message}` : t('Could not update folder trust. Try again.', 'Не удалось изменить доверие к папке. Повторите попытку.'));
      }
      finally { setBusy(false); void refresh(); }
    }} aria-label={state.trusted ? t('Revoke trust for project settings in this folder', 'Отключить доверие к настройкам проекта в этой папке') : t('Trust project settings in this folder (Claude and Codex)', 'Доверять настройкам проекта в этой папке (Claude и Codex)')}>
      <span className="hoh-folder-trust__text">{state.trusted ? t('Revoke trust…', 'Отключить доверие…') : t('Trust project settings in this folder (Claude and Codex)…', 'Доверять настройкам проекта в этой папке (Claude и Codex)…')}</span>
      <span className="hoh-folder-trust__compact-action" aria-hidden="true">{state.trusted ? t('Revoke…', 'Отключить…') : t('Trust…', 'Доверять…')}</span>
    </button>}
    {trustError && <span role="alert">{trustError}</span>}
  </span>;
}
