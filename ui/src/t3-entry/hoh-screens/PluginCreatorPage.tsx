import { ArrowUp, Folder, FolderPlus, Puzzle } from 'lucide-react';
import { useNavigate } from '@tanstack/react-router';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { useAtomValue } from '@effect/atom-react';
import { ProviderMark } from '../../screens/shared/ProviderMark';
import { HOH_ENVIRONMENT_ID } from '../../hoh-host/config';
import {
  MAX_PLUGIN_BRIEF, type PluginCreatorApi, type PluginCreatorOptions,
} from '../../hoh-host/plugin-creator';
import { Select, SelectItem, SelectPopup, SelectTrigger } from '../../t3/base/web/components/ui/select';
import { VOICE_RECORDING_LIMIT_SECONDS } from '@t3tools/client-runtime/voice-input';
import { ComposerSpeechButton, ComposerSpeechRecordingPill } from '~/components/chat/ComposerSpeechButton';
import { primaryServerKeybindingsAtom } from '~/state/server';
import { useDictationShortcut } from '~/speech/useDictationShortcut';
import { useWhisperDictation } from './whisper/useComposerSpeechInput';
import './plugin-creator.css';

const starters = [
  'Summarize session activity',
  'Add a command for my team',
  'Show a result in the chat panel',
];
const CREATOR_DRAFT_KEY = 'hoh.plugin-creator.draft.v1';

function readCreatorDraft(): { projectId: string; brief: string } {
  try {
    const value = sessionStorage.getItem(CREATOR_DRAFT_KEY);
    if (!value) return { projectId: '', brief: '' };
    const draft = JSON.parse(value) as { projectId?: unknown; brief?: unknown };
    return {
      projectId: typeof draft.projectId === 'string' ? draft.projectId : '',
      brief: typeof draft.brief === 'string' ? draft.brief.slice(0, MAX_PLUGIN_BRIEF) : '',
    };
  } catch {
    return { projectId: '', brief: '' };
  }
}

function saveCreatorDraft(projectId: string, brief: string) {
  try { sessionStorage.setItem(CREATOR_DRAFT_KEY, JSON.stringify({ projectId, brief })); }
  catch { /* Draft recovery is best effort when storage is unavailable. */ }
}

interface Props {
  creator?: PluginCreatorApi;
  onAddProject(): void;
  onOpenThread(threadId: string): void;
}

export function PluginCreatorPage({
  creator = window.__HOH_PLUGIN_CREATOR__,
  onAddProject,
  onOpenThread,
}: Props) {
  const pageTitle = useRef<HTMLHeadingElement>(null);
  const [options, setOptions] = useState<PluginCreatorOptions | null>(null);
  const [projectFilter, setProjectFilter] = useState('');
  const [loadError, setLoadError] = useState('');
  const [optionsAttempt, setOptionsAttempt] = useState(0);
  const [error, setError] = useState('');
  const [draft] = useState(readCreatorDraft);
  const [projectId, setProjectId] = useState(draft.projectId);
  const [executor, setExecutor] = useState('');
  const [brief, setBrief] = useState(draft.brief);
  const [pending, setPending] = useState(false);
  const composer = useRef<HTMLTextAreaElement>(null);
  const launching = useRef(false);
  const mounted = useRef(false);
  const knownProjectIds = useRef<Set<string> | null>(null);
  const navigate = useNavigate();

  useEffect(() => { pageTitle.current?.focus({ preventScroll: true }); }, []);

  useEffect(() => {
    saveCreatorDraft(projectId, brief);
  }, [projectId, brief]);

  useEffect(() => {
    mounted.current = true;
    let generation = 0;
    const refresh = async () => {
      const current = ++generation;
      try {
        if (!creator) throw new Error('Plugin Creator is unavailable.');
        const result = await creator.options();
        if (generation === current) {
          const nextIds = new Set(result.projects.map(project => project.id));
          if (knownProjectIds.current === null) knownProjectIds.current = nextIds;
          else {
            const added = result.projects.filter(project => !knownProjectIds.current?.has(project.id));
            if (added.length === 1) setProjectId(added[0].id);
            knownProjectIds.current = nextIds;
          }
          setOptions(result);
          setLoadError('');
        }
      } catch (error) {
        if (generation === current) {
          setOptions(null);
          setLoadError(error instanceof Error ? error.message : 'Could not load Plugin Creator.');
        }
      }
    };
    const unsubscribe = creator?.subscribe(() => { void refresh(); });
    void refresh();
    return () => {
      mounted.current = false;
      generation++;
      unsubscribe?.();
    };
  }, [creator, optionsAttempt]);

  const available = options?.harnesses.filter(harness => harness.available) ?? [];
  const selected = options?.harnesses.find(harness => harness.executor === executor)
    ?? (available.length === 1 ? available[0] : undefined);
  const project = options?.projects.find(project => project.id === projectId)
    ?? (options?.projects.length === 1 ? options.projects[0] : undefined);
  const projectTitleCounts = new Map<string, number>();
  for (const option of options?.projects ?? []) projectTitleCounts.set(option.title, (projectTitleCounts.get(option.title) ?? 0) + 1);
  const duplicateProjectTitles = new Set([...projectTitleCounts].filter(([, count]) => count > 1).map(([title]) => title));
  const showProjectFilter = duplicateProjectTitles.size > 0;
  const filteredProjects = (options?.projects ?? []).filter(option => {
    const query = projectFilter.trim().toLocaleLowerCase();
    return !query || `${option.title} ${option.path}`.toLocaleLowerCase().includes(query);
  });
  const voice = useWhisperDictation({
    ownerKey: 'plugin-creator-brief',
    disabled: pending || !options,
    readDraft: () => ({ text: brief }),
    commitDraft: text => {
      if (text.length > MAX_PLUGIN_BRIEF) {
        setError(`The plugin request cannot exceed ${MAX_PLUGIN_BRIEF.toLocaleString()} characters.`);
        return;
      }
      setBrief(text);
      saveCreatorDraft(projectId, text);
      setError('');
      const editor = composer.current;
      window.requestAnimationFrame(() => {
        if (editor && composer.current === editor) {
          editor.focus();
          editor.setSelectionRange(text.length, text.length);
        }
      });
    },
  });
  const keybindings = useAtomValue(primaryServerKeybindingsAtom);
  const shortcutLabel = useDictationShortcut({
    keybindings,
    speech: voice,
    disabled: pending || !options,
    terminalOpen: false,
    modelPickerOpen: false,
    targetRef: composer,
  });
  const canLaunch = !!(creator && project && selected?.available && brief.trim() && !pending && !voice.blocksSubmission);
  const setupRequired = !pending && (selected?.available === false || available.length === 0);

  function openProviderSetup() {
    void navigate({ to: '/settings/providers', search: { environmentId: HOH_ENVIRONMENT_ID } });
  }

  function openVoiceSettings() {
    void navigate({ to: '/settings/voice', hash: 'hoh-whisper-settings' });
  }

  function startDictation() {
    setError('');
    void voice.start();
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!creator || !project || !selected?.available || !canLaunch || launching.current) return;
    launching.current = true;
    setPending(true);
    setError('');
    try {
      const id = await creator.launch({ projectId: project.id, executor: selected.executor, brief: brief.trim() });
      // Navigation belongs to the launch result, not to this page's mounted state.
      // If the user navigated away while launch was pending, still take them to the chat.
      onOpenThread(id);
    } catch (error) {
      setError(error instanceof Error ? error.message : 'Could not start the harness.');
    } finally {
      launching.current = false;
      if (mounted.current) setPending(false);
    }
  }

  return (
    <main className="hoh-plugin-creator" aria-labelledby="plugin-creator-title">
      <header className="hoh-plugin-creator__header">
        <Puzzle size={16} aria-hidden />
        <span>Plugin Creator</span>
      </header>
      <div className="hoh-plugin-creator__lane">
        <section className="hoh-plugin-creator__intro">
          <div className="hoh-plugin-creator__mark" aria-hidden><Puzzle size={27} strokeWidth={1.5} /></div>
          <h1 ref={pageTitle} id="plugin-creator-title" tabIndex={-1}>What should your plugin do?</h1>
          <p>Describe what you need. The harness will start from a clear request and ask only when a decision is missing. Permission changes still need your approval.</p>
          {!project ? <p>Choose or create a dedicated starting folder for the source and chat, such as “Atelier Plugins” in your home folder. Use the folder action below; no hidden files are added before you start.</p> : null}
          {options && !brief && !pending ? (
            <div className="hoh-plugin-creator__starters" role="group" aria-label="Example requests">
              {starters.map(starter => (
                <button type="button" key={starter} onClick={() => {
                  setBrief(starter);
                  saveCreatorDraft(projectId, starter);
                  setError('');
                  composer.current?.focus();
                }}>
                  {starter}
                </button>
              ))}
            </div>
          ) : null}
        </section>

        {loadError ? <div role="alert"><p>{loadError}</p>
          <button type="button" className="hoh-plugin-creator__setup" onClick={() => {
            setOptions(null);
            setLoadError('');
            setOptionsAttempt(attempt => attempt + 1);
          }}>Retry</button>
        </div> : !options ? <p role="status">Loading projects and harnesses…</p> : (
          <form className="hoh-plugin-creator__composer" onSubmit={submit}
            onKeyDown={event => {
              if (event.key === 'Escape' && voice.blocksSubmission) {
                event.preventDefault();
                event.stopPropagation();
                voice.cancel();
              }
            }}>
            <textarea id="plugin-creator-brief" ref={composer} rows={3} aria-label="Plugin request"
              maxLength={MAX_PLUGIN_BRIEF} value={brief} disabled={pending} readOnly={voice.freezesEditor}
              placeholder="Describe the plugin you want to build…"
              onChange={event => {
                const next = event.target.value;
                setBrief(next);
                saveCreatorDraft(projectId, next);
                setError('');
              }}
              onKeyDown={event => {
                if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
                  event.preventDefault();
                  if (!voice.blocksSubmission) event.currentTarget.form?.requestSubmit();
                }
              }} />
            <div className="hoh-plugin-creator__toolbar">
              <div className="hoh-plugin-creator__options">
                {options.projects.length ? (
                  <>
                    {showProjectFilter ? (
                      <label className="hoh-plugin-creator__folder-filter">
                        <span>{duplicateProjectTitles.size === 1 ? 'Filter matching folders by name or path' : 'Filter folders by name or path'}</span>
                        <input type="search" value={projectFilter} disabled={pending}
                          onChange={event => setProjectFilter(event.target.value)} />
                      </label>
                    ) : null}
                    <Select value={project?.id ?? null} disabled={pending}
                      onValueChange={value => {
                        const next = value ?? '';
                        setProjectId(next);
                        saveCreatorDraft(next, brief);
                        setError('');
                      }}>
                      <SelectTrigger id="plugin-creator-project" className="hoh-plugin-creator__picker"
                        variant="ghost" size="sm"
                        aria-label={project ? `Plugin folder: ${project.title}, ${project.path}` : 'Plugin folder'} title={project?.path}>
                        <Folder size={16} aria-hidden />
                        <span className="hoh-plugin-creator__folder-selection">
                          <span className="hoh-plugin-creator__folder-selection-name">{project?.title ?? 'Choose a folder'}</span>
                          {project && duplicateProjectTitles.has(project.title) ? <span className="hoh-plugin-creator__folder-selection-path">{project.path}</span> : null}
                        </span>
                      </SelectTrigger>
                      <SelectPopup alignItemWithTrigger={false} className="hoh-plugin-creator__picker-list">
                        {filteredProjects.map(option => {
                          const optionLabel = `${option.title} — ${option.path}`;
                          return (
                            <SelectItem key={option.id} value={option.id} label={optionLabel} title={option.path}>
                              <span className="hoh-plugin-creator__folder-option">
                                <span className="hoh-plugin-creator__folder-name">{option.title}</span>
                                <span className="hoh-plugin-creator__folder-path">{option.path}</span>
                              </span>
                            </SelectItem>
                          );
                        })}
                        {!filteredProjects.length ? <SelectItem value="__hoh-no-folder-match__" label="No folders match this filter." disabled>
                          <span className="hoh-plugin-creator__folder-empty">No folders match this filter.</span>
                        </SelectItem> : null}
                      </SelectPopup>
                    </Select>
                  </>
                ) : null}
                <button type="button" className="hoh-plugin-creator__add" aria-label="Choose or create starting folder"
                  title="Choose an existing folder or create a dedicated project folder for your plugin work" disabled={pending} onClick={onAddProject}>
                  <FolderPlus size={16} aria-hidden />
                  {!options.projects.length ? 'Choose or create starting folder' : 'Choose or create folder'}
                </button>
                <Select value={selected?.executor ?? null} disabled={pending}
                  onValueChange={value => setExecutor(value ?? '')}>
                  <SelectTrigger id="plugin-creator-harness" className="hoh-plugin-creator__picker"
                    variant="ghost" size="sm" aria-label="Harness" title={selected?.model}>
                    {selected ? <ProviderMark icon={selected.executor === 'codex' ? 'openai' : 'claude'} /> : <Puzzle size={16} aria-hidden />}
                    <span className="truncate">{selected?.name ?? 'Choose a harness'}</span>
                  </SelectTrigger>
                  <SelectPopup alignItemWithTrigger={false} className="hoh-plugin-creator__picker-list">
                    {options.harnesses.map(harness => (
                      <SelectItem key={harness.executor} value={harness.executor} label={harness.name}
                        disabled={!harness.available}>
                        <span className="flex items-center gap-2">
                          <ProviderMark icon={harness.executor === 'codex' ? 'openai' : 'claude'} />
                          <span>{harness.name}{harness.available ? '' : ' · Unavailable'}</span>
                        </span>
                      </SelectItem>
                    ))}
                  </SelectPopup>
                </Select>
              </div>
              <div className="hoh-plugin-creator__actions">
                {voice.available && (
                  <>
                    <ComposerSpeechRecordingPill state={voice.state} progress={null} level={voice.level}
                      recordingStartedAt={voice.recordingStartedAt} recordingLimitSeconds={VOICE_RECORDING_LIMIT_SECONDS} finishShortcutLabel={shortcutLabel} cancelShortcutLabel="Esc"
                      disabled={pending} onStart={startDictation} onStop={() => void voice.stop()}
                      onCancel={voice.cancel} onSkipPostProcessing={() => {}} />
                    <ComposerSpeechButton state={voice.state} shortcutLabel={shortcutLabel} disabled={pending} onStart={startDictation} />
                  </>
                )}
                {setupRequired ? (
                  <button type="button" className="hoh-plugin-creator__setup" onClick={openProviderSetup}>
                    Set up an agent
                  </button>
                ) : (
                  <button type="submit" className="hoh-plugin-creator__send" aria-label="Send plugin request"
                    title="Send plugin request" disabled={!canLaunch}>
                    <ArrowUp size={19} aria-hidden />
                  </button>
                )}
              </div>
            </div>
            {pending ? <p role="status">Opening {selected?.name} chat…</p> : null}
            {voice.settingsStatus === 'loading' ? <p role="status">Loading dictation settings…</p> : null}
            {voice.settingsStatus === 'error' ? <p role="alert">{voice.whisperError ?? 'Dictation settings need attention.'}{' '}
              <button type="button" className="underline" onClick={openVoiceSettings}>Open voice settings</button>
            </p> : null}
            {voice.settingsStatus === 'unavailable' ? <p role="alert">Dictation module is unavailable.{' '}
              <button type="button" className="underline" onClick={openVoiceSettings}>Open voice settings</button>
            </p> : null}
            {voice.whisperError ? <p role="alert">{voice.whisperError}</p> : null}
            {error ? <p role="alert">{error}</p> : null}
            {!pending && !error && (selected?.available === false || !available.length) ? (
              <p role="status">{selected?.reason ?? options.harnesses.find(harness => harness.reason)?.reason ?? 'Connect a harness to send your request.'}</p>
            ) : null}
          </form>
        )}
      </div>
    </main>
  );
}
