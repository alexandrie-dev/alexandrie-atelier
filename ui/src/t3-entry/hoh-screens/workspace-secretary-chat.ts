import { useNavigate } from '@tanstack/react-router';
import { scopeProjectRef } from '@t3tools/client-runtime/environment';
import { EnvironmentId, ThreadId } from '@t3tools/contracts';
import { DraftId, useComposerDraftStore } from '~/composerDraftStore';
import { useScratchProject } from '~/hooks/useScratchProject';
import { newDraftId, newThreadId } from '~/lib/utils';
import { HOH_ENVIRONMENT_ID } from '../../hoh-host/config';
import {
  isSecretaryThreadId, secretaryPromptPrefix, SECRETARY_THREAD_PREFIX, type SecretaryChatInput,
} from '../../hoh-host/secretary-chat';
import { pages } from './pages';

export interface SecretaryChatEvent {
  type: 'secretaryChat' | 'mountFailed';
  requestId?: number;
  action?: 'openChat' | 'getProposal';
  input?: SecretaryChatInput;
  message?: string;
}

interface Binding {
  draftId: DraftId;
  threadId: ThreadId;
}

type ChatTarget = { threadId: ThreadId } | (Binding & { newProject?: ReturnType<typeof scopeProjectRef> });
const currentBindings = new Map<string, Binding>();
const environmentId = EnvironmentId.make(HOH_ENVIRONMENT_ID);
const bindingKey = (packageId: string) => `hoh:workspace-secretary:v1:${packageId}`;

function readBinding(packageId: string): Binding | undefined {
  const current = currentBindings.get(packageId);
  if (current) return current;
  try {
    const saved = JSON.parse(localStorage.getItem(bindingKey(packageId)) ?? 'null');
    if (typeof saved?.draftId === 'string' && typeof saved.threadId === 'string' && isSecretaryThreadId(saved.threadId)) {
      return { draftId: DraftId.make(saved.draftId), threadId: ThreadId.make(saved.threadId) };
    }
  } catch { /* Losing the stored chat link leaves the ordinary conversation in the sidebar. */ }
  return undefined;
}

function saveBinding(packageId: string, binding: Binding) {
  currentBindings.set(packageId, binding);
  try { localStorage.setItem(bindingKey(packageId), JSON.stringify(binding)); }
  catch { /* The current window can still reopen the conversation. */ }
}

function secretaryApi() {
  const api = window.__HOH_SECRETARY_CHAT__;
  if (!api) throw new Error('Чат секретаря недоступен.');
  return api;
}

export function useWorkspaceSecretaryChat() {
  const navigate = useNavigate();
  const scratch = useScratchProject();

  async function findTarget(packageId: string, isCurrent: () => boolean): Promise<ChatTarget | undefined> {
    const binding = readBinding(packageId);
    if (binding) {
      if (await secretaryApi().hasThread(binding.threadId)) return { threadId: binding.threadId };
      if (!isCurrent()) return;
      const draft = useComposerDraftStore.getState().getDraftSession(binding.draftId);
      if (draft?.threadId === binding.threadId && !draft.promotedTo) return binding;
    }

    const project = await scratch.openScratchProject(environmentId);
    if (!isCurrent()) return;
    if (!project) throw new Error('Не удалось открыть чат секретаря.');
    return {
      threadId: ThreadId.make(SECRETARY_THREAD_PREFIX + newThreadId()), draftId: newDraftId(),
      newProject: scopeProjectRef(project.environmentId, project.id),
    };
  }

  return {
    async open(packageId: string, input: SecretaryChatInput, isCurrent: () => boolean, accept: () => Promise<boolean>) {
      const api = secretaryApi();
      // Report an invalid request to the plugin while the native reply is still pending.
      secretaryPromptPrefix(input);
      const target = await findTarget(packageId, isCurrent);
      if (!target || !isCurrent()) return;
      const accepted = await accept();
      if (!accepted || !isCurrent()) return;

      api.bind(target.threadId, input);
      if ('draftId' in target) {
        if (target.newProject) {
          const store = useComposerDraftStore.getState();
          // Keep the secretary away from the scratch project's ordinary draft slot.
          store.setLogicalProjectDraftThreadId(bindingKey(packageId), target.newProject, target.draftId, {
            threadId: target.threadId, envMode: 'local',
          });
          store.applyStickyState(target.draftId);
          saveBinding(packageId, { draftId: target.draftId, threadId: target.threadId });
        }
        await navigate({ to: '/draft/$draftId', params: { draftId: target.draftId } });
      } else {
        await navigate({ to: '/$environmentId/$threadId', params: { environmentId, threadId: target.threadId } });
      }
      pages.close();
    },
    async getProposal(packageId: string) {
      const binding = readBinding(packageId);
      return binding ? secretaryApi().getProposal(binding.threadId) : null;
    },
  };
}
