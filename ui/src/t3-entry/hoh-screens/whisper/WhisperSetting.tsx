import { isTauri } from '@tauri-apps/api/core';
import { useLocale } from 'gt-react';
import { Link, useNavigate } from '@tanstack/react-router';
import { AudioLinesIcon } from 'lucide-react';
import { useRef, useState, type FormEvent } from 'react';
import { Button } from '~/components/ui/button';
import { Input } from '~/components/ui/input';
import { checkWhisperServer, retryWhisperSettings, saveWhisperServer, useWhisperSettings, whisperFailureMessage } from '../../whisper/client';
import { readWhisperResume, writeWhisperResume } from '../../whisper/resume';
import { openExternalLink } from '../../external-links';

const serverGuide = 'https://github.com/ggml-org/whisper.cpp/tree/master/examples/server';

export function WhisperSettingsLink() {
  const settings = useWhisperSettings();
  const serverUrl = settings.serverUrl;
  const russian = useLocale() === 'ru';
  if (serverUrl === undefined) return null;
  return (
    <Button
      id="hoh-whisper-settings"
      variant="outline"
      size="sm"
      className="self-start"
      render={<Link to="/settings/voice" hash="hoh-whisper-settings" />}
    >
      <AudioLinesIcon />
      {russian ? 'Настройки диктовки' : 'Dictation settings'}
    </Button>
  );
}

export function WhisperSetting() {
  const navigate = useNavigate();
  const settings = useWhisperSettings();
  const serverUrl = settings.serverUrl;
  const russian = useLocale() === 'ru';
  const [draft, setDraft] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const saving = useRef(false);
  const [ready, setReady] = useState(false);
  const [resume] = useState(readWhisperResume);
  const [error, setError] = useState<string | null>(null);
  const [guideFailed, setGuideFailed] = useState(false);

  const value = draft ?? (serverUrl ?? '');
  const trimmed = value.trim();
  const title = russian ? 'Голосовой ввод Whisper' : 'Whisper dictation';

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving.current || (!trimmed && !serverUrl)) return;
    saving.current = true;
    setChecking(true);
    setError(null);
    setReady(false);
    try {
      if (trimmed) {
        const probe = await checkWhisperServer(trimmed);
        if (probe.kind !== 'checked') {
          setError(probe.kind === 'error' ? whisperFailureMessage(probe.failure, russian)
            : russian ? 'Сервер вернул неожиданный ответ.' : 'The server returned an unexpected response.');
          return;
        }
      }
      if (trimmed !== (serverUrl ?? '')) {
        const saved = await saveWhisperServer(trimmed);
        if (saved.kind === 'error') {
          setError(whisperFailureMessage(saved.failure, russian));
          return;
        }
        if (saved.kind !== 'settings') throw new Error('Unexpected Whisper settings response');
        setDraft(null);
      }
      setReady(Boolean(trimmed));
    } catch {
      setError(russian ? 'Не удалось проверить Whisper.' : 'Could not check Whisper.');
    } finally {
      saving.current = false;
      setChecking(false);
    }
  }

  async function continueDictation() {
    if (!resume || resume.phase !== 'pending') return;
    writeWhisperResume({ ...resume, phase: 'start' });
    try {
      await navigate({ href: resume.href });
    } catch {
      writeWhisperResume(resume);
      setError(russian ? 'Не удалось вернуться к черновику.' : 'Could not return to your draft.');
    }
  }

  return (
    <section id="hoh-whisper-settings" className="space-y-3 rounded-xl border border-border/70 bg-card/40 p-4"
      aria-labelledby="hoh-whisper-title">
      <h2 id="hoh-whisper-title" className="text-sm font-medium">{title}</h2>
      <form className="space-y-2" onSubmit={save}>
        <label htmlFor="hoh-whisper-url" className="text-sm">
          {russian ? 'Адрес сервера распознавания речи' : 'Speech recognition server address'}
        </label>
        <div className="flex items-center gap-2">
          <Input id="hoh-whisper-url" type="url" placeholder="http://127.0.0.1:8765" value={value}
            maxLength={2048} spellCheck={false} autoComplete="off" disabled={checking}
            aria-invalid={error !== null} aria-describedby={error ? 'hoh-whisper-error' : 'hoh-whisper-description'}
            onChange={event => { setDraft(event.target.value); setError(null); setReady(false); }} />
          <Button type="submit" variant="outline" disabled={checking || (!trimmed && !serverUrl)}>
            {checking ? (russian ? 'Проверяем…' : 'Checking…')
              : !trimmed ? (russian ? 'Отключить диктовку' : 'Turn off dictation')
              : (russian ? 'Проверить и сохранить' : 'Check and save')}
          </Button>
        </div>
        <p id="hoh-whisper-description" className="text-xs text-muted-foreground">
          {russian
            ? 'Скачайте модель Whisper и запустите совместимый сервер whisper.cpp. Введите HTTP-адрес компьютера и порт сервера. Проверка отправит одну секунду синтетической тишины; для диктовки нужна установленная модель, а записи будут отправляться на этот адрес.'
            : 'Download a Whisper model and run a compatible whisper.cpp server. Enter the computer address and server port. The check sends one second of synthetic silence; dictation needs an installed model and sends recordings to this address.'}
        </p>
        <code className="block overflow-x-auto rounded bg-muted px-2 py-1 text-xs">
          whisper-server -m models/ggml-base.bin --host 127.0.0.1 --port 8765 --inference-path /transcribe
        </code>
        <p className="text-xs text-muted-foreground">
          {russian ? 'В справке сервера есть команды запуска и формат запроса.' : 'The server guide documents launch options and the request format.'}{' '}
          <a className="underline underline-offset-2" href={serverGuide} target="_blank" rel="noreferrer"
            onClick={event => {
              if (!isTauri()) return;
              event.preventDefault();
              setGuideFailed(false);
              void openExternalLink(serverGuide).catch(() => setGuideFailed(true));
            }}>
            {russian ? 'Справка whisper.cpp' : 'whisper.cpp server guide'}
          </a>
        </p>
        {guideFailed && <p role="status" className="text-xs text-destructive">
          {russian ? 'Не удалось открыть справку. Нажмите ссылку ещё раз.' : 'Could not open the guide. Try the link again.'}
        </p>}
        {settings.status === 'loading' && <p role="status" className="text-sm">{russian ? 'Загружаем настройки диктовки…' : 'Loading dictation settings…'}</p>}
        {settings.status === 'error' && <div role="alert" className="space-y-2 text-sm text-destructive">
          <p>{settings.error
            ? whisperFailureMessage(settings.error, russian)
            : russian ? 'Не удалось загрузить настройки диктовки.' : 'Could not load dictation settings.'}</p>
          <Button type="button" variant="outline" onClick={() => void retryWhisperSettings()}>
            {russian ? 'Повторить загрузку настроек' : 'Retry loading settings'}
          </Button>
        </div>}
        {settings.status === 'unavailable' && <div role="alert" className="space-y-2 text-sm">
          <p>{russian ? 'Модуль диктовки недоступен. Проверьте установку и повторите загрузку.' : 'Dictation is unavailable. Check its installation and retry loading.'}</p>
          <Button type="button" variant="outline" onClick={() => void retryWhisperSettings()}>
            {russian ? 'Повторить загрузку настроек' : 'Retry loading settings'}
          </Button>
        </div>}
        {ready && <p role="status" className="text-sm">{russian ? 'Модель обработала тестовую запись. Адрес сохранён.' : 'The model processed the test recording. The address is saved.'}</p>}
        {error && <p id="hoh-whisper-error" role="alert" className="text-sm text-destructive">{error}</p>}
        {ready && resume?.phase === 'pending' && (
          <Button type="button" onClick={() => void continueDictation()}>
            {russian ? 'Продолжить диктовку' : 'Continue dictation'}
          </Button>
        )}
      </form>
    </section>
  );
}
