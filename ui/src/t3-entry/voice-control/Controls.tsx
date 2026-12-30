import { useLayoutEffect, useState, useSyncExternalStore } from 'react';
import { useNavigate, useParams } from '@tanstack/react-router';
import { useLocale } from 'gt-react';
import { AudioLinesIcon, MicOffIcon, MousePointer2Icon } from 'lucide-react';
import { Button } from '~/components/ui/button';
import { Input } from '~/components/ui/input';
import { SidebarMenuButton } from '~/components/ui/sidebar';
import { HOH_ENVIRONMENT_ID } from '../../hoh-host/config';
import { pages } from '../hoh-screens/pages';
import { useWhisperSettings } from '../whisper/client';
import { localWhisper, openPilot, setChat, setName, setVisible, snapshot, startVoice, stopVoice, subscribe } from './runtime';

function useVoice() {
  const ru = useLocale() === 'ru';
  const state = useSyncExternalStore(subscribe, snapshot);
  const label = {
    off: ru ? 'Голосовое управление' : 'Voice control',
    starting: ru ? 'Включаю микрофон' : 'Starting microphone',
    waiting: ru ? 'Жду имя' : 'Waiting for name',
    listening: ru ? 'Слушаю' : 'Listening',
    thinking: ru ? 'Распознаю' : 'Transcribing',
    speaking: ru ? 'Говорю' : 'Speaking',
  }[state.phase];
  return { ...state, label, ru, on: state.phase !== 'off' };
}

export function VoiceButton() {
  const { ru, label, name, on, error, phase, pilot } = useVoice();
  const compact = phase === 'waiting' ? (ru ? 'Жду имя' : 'Ready') : phase === 'starting' ? (ru ? 'Запуск' : 'Starting') : label;
  const navigate = useNavigate();
  const id = useParams({ strict: false, select: params => params.threadId });
  const page = useSyncExternalStore(pages.subscribe, pages.current);
  useLayoutEffect(() => {
    const open = (threadId: string) => {
      pages.close();
      void navigate({ to: '/$environmentId/$threadId', params: { environmentId: HOH_ENVIRONMENT_ID, threadId } });
    };
    setChat(page ? undefined : id, open);
    return () => setChat(undefined, undefined);
  }, [id, navigate, page]);
  const title = on ? (ru ? 'Выключить микрофон' : 'Stop microphone') : label;
  const control = pilot ? (ru ? 'Завершить сеанс' : 'End session') : (ru ? 'Управление компьютером' : 'Control computer');
  return (<>
    <SidebarMenuButton type="button" className="hoh-side__action" data-voice-pilot=""
      aria-label={control} tooltip={control + ' · Ctrl+Space'} isActive={pilot}
      onClick={() => pilot ? stopVoice() : void openPilot()}>
      <MousePointer2Icon aria-hidden />
      <span data-hoh-rail-label="">{control}</span>
    </SidebarMenuButton>
    <SidebarMenuButton type="button" className="hoh-side__action" data-voice-toggle=""
      aria-label={title} tooltip={error || title} isActive={on}
      onClick={() => {
        if (on) return stopVoice();
        pages.close();
        void navigate({ to: '/settings/voice', hash: 'atelier-voice' });
      }}>
      {on ? <MicOffIcon aria-hidden /> : <AudioLinesIcon aria-hidden />}
      <span data-hoh-rail-label="" className={error ? 'text-destructive' : undefined}>
        {error ? (ru ? 'Ошибка микрофона' : 'Voice error') : on ? name + ' · ' + compact : label}
      </span>
    </SidebarMenuButton>
  </>);
}

export function VoiceControls({ microphoneId }: { microphoneId?: string | null }) {
  const { ru, label, name, error, on, phase, visible, pilot } = useVoice();
  const [draft, edit] = useState(name);
  const valid = /^\p{L}+$/u.test(draft.trim());
  const local = localWhisper(useWhisperSettings().serverUrl);
  return (
    <section id="atelier-voice" className="space-y-3 rounded-xl border border-border/70 bg-card/40 p-4" aria-labelledby="voice-title">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="voice-title" className="text-sm font-medium">{ru ? 'Голосовое управление' : 'Voice control'}</h2>
        <span className="text-xs text-muted-foreground" role="status">{on ? label : ru ? 'Выключено' : 'Off'}</span>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="button" size="sm" onClick={() => pilot ? stopVoice() : void openPilot(microphoneId ?? '')}>
          <MousePointer2Icon aria-hidden />
          {pilot ? (ru ? 'Завершить сеанс' : 'End session') : (ru ? 'Управлять компьютером' : 'Control computer')}
        </Button>
        <span className="text-xs text-muted-foreground">Ctrl+Space</span>
      </div>
      <p className="text-xs text-muted-foreground">{ru
        ? 'В сеансе говори без имени или печатай в панели. Codex получает снимки экрана и управляет мышью и клавиатурой. «Стоп» прерывает задачу. Ctrl+Space закрывает сеанс.'
        : 'Speak without a wake word or type in the panel. Codex receives screenshots and controls your mouse and keyboard. Stop cancels a task. Ctrl+Space ends the session.'}</p>
      <p className="text-sm text-muted-foreground">{ru
        ? 'Скажи имя и задай задачу. После паузы она уйдёт в отдельный чат Codex. Пока микрофон включён, Джарвис получает новые ответы других чатов, кратко озвучивает их и предлагает следующий шаг.'
        : 'Say the name and your task. After a pause it goes to a dedicated Codex chat. While listening, Jarvis receives new replies from other chats, speaks short summaries and suggests next steps.'}</p>
      <div className="flex flex-wrap gap-2" role="group" aria-label={ru ? 'Как следить за чатами' : 'Chat monitoring'}>
        <Button type="button" size="sm" aria-pressed={visible} variant={visible ? 'default' : 'outline'} onClick={() => setVisible(true)}>
          {ru ? 'Открывать чаты' : 'Open chats'}
        </Button>
        <Button type="button" size="sm" aria-pressed={!visible} variant={visible ? 'outline' : 'default'} onClick={() => setVisible(false)}>
          {ru ? 'В фоне' : 'In background'}
        </Button>
      </div>
      <p className="text-xs text-muted-foreground">{ru
        ? (visible ? 'При озвучке Джарвис покажет окно Atelier и откроет нужный чат.' : 'Джарвис следит за ответами, не переключая окно и чаты.')
        : (visible ? 'Jarvis shows Atelier and opens each chat as it speaks.' : 'Jarvis follows replies without switching windows or chats.')}</p>
      <form className="space-y-2" onSubmit={event => {
        event.preventDefault();
        if (on) return stopVoice();
        if (!valid || !local) return;
        setName(draft);
        void startVoice(microphoneId ?? '');
      }}>
        <label className="text-sm" htmlFor="voice-name">{ru ? 'Имя для активации' : 'Wake name'}</label>
        <div className="flex items-center gap-2">
          <Input id="voice-name" value={draft} disabled={on} aria-invalid={!valid}
            onChange={event => edit(event.target.value)} onBlur={() => setName(draft)} />
          <Button size="sm" type="submit" disabled={!on && (!valid || !local)} variant={on ? 'outline' : 'default'}>
            {on ? (ru ? 'Выключить' : 'Turn off') : (ru ? 'Включить' : 'Turn on')}
          </Button>
        </div>
      </form>
      {!valid && <p className="text-xs text-destructive">{ru ? 'Введи одно слово буквами.' : 'Enter one word using letters.'}</p>}
      {!local && <p className="text-xs text-muted-foreground">{ru ? 'Укажи адрес локального Whisper ниже.' : 'Set the local Whisper address below.'}</p>}
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <p className="text-xs text-muted-foreground">{ru
        ? 'Чтобы подтвердить предложение, скажи «' + name + ', отправь». Для отказа скажи «' + name + ', отмени». Другие команды — «прочитай чат» и название, «в этот чат» и текст, «статус», «выключись». Речь у микрофона распознаёт локальный Whisper.'
        : 'Say “' + name + ', отправь” to approve a suggestion or “' + name + ', отмени” to discard it. Try «прочитай чат» and its title, «в этот чат» and your message, «статус» or «выключись». Local Whisper transcribes nearby speech.'}</p>
      {phase === 'speaking' && <p className="text-xs">{ru ? 'Микрофон на паузе до конца ответа.' : 'Listening resumes after playback.'}</p>}
    </section>
  );
}
