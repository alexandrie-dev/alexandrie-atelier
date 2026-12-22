// The engine as the Tauri host exposes it to the main window (apps/hoh-desktop/src/native.rs):
// the same commands and events the current window uses, plus `approval_decide` for permission
// requests answered in the chat.
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { classifyMarkdownImageSource } from '@t3tools/client-runtime/markdown-images';
import { chatMarkdownImageSources } from '@t3tools/shared/markdownPipeline';
import { newProjectFolderName } from '@t3tools/shared/path';
import { subscribeEngineNotifications } from '../lib/engine-notifications.ts';
import type { EngineNotification, EngineQuestion, EngineStatus, FolderListing, HohEngine } from './engine.ts';
import { createImageSnapshotCapture } from './image-snapshots.ts';

export function tauriEngine(): HohEngine {
  const captureImages = createImageSnapshotCapture(
    chatMarkdownImageSources,
    source => {
      const image = classifyMarkdownImageSource(source);
      return image._tag === 'WorkspaceFile' ? image.path : undefined;
    },
    input => invoke('read_image_asset', { ...input, snapshotOnly: true }),
  );
  return {
    request: (method, params) => invoke('engine_request', { method, params }),
    windowTerminal: params => invoke('engine_request', { method: 'hoh/terminal', params }),
    async environmentPlatform() {
      const { os, arch } = await invoke<{ os: string; arch: string }>('environment_platform');
      return {
        os: os === 'win32' || os === 'windows' ? 'windows' : os === 'darwin' || os === 'linux' ? os : 'unknown',
        arch: arch === 'x64' || arch === 'arm64' ? arch : 'other',
      };
    },
    projectGit: input => invoke('project_git', input),
    projectGitWrite: input => invoke('project_git_write', input),
    projectWorktree: input => invoke('project_worktree', input),
    projectActionRun: request => invoke('project_action_run', { request }),
    projectActionStatus: (threadId, stop) => invoke('project_action_status', { threadId, stop }),
    keybindingsDisk: {
      read: () => invoke('keybindings_read'),
      write: (revision, contents) => invoke('keybindings_write', { revision, contents }),
      open: editor => invoke('keybindings_open', { editor }),
    },
    confirmExternalImage: input => invoke('confirm_external_image', input),
    previewVisual: input => invoke('preview_html', { ...input, path: '' }),
    readImageAsset: input => invoke('read_image_asset', { sessionId: input.sessionId, path: input.path }),
    subscribe: listener => subscribeEngineNotifications<EngineNotification>(notification => {
      listener(notification);
      captureImages(notification);
    }),
    pendingApprovals: () => invoke('engine_request', { method: 'app/pending-approvals', params: {} }),
    async subscribeStatus(listener) {
      let receivedEvent = false;
      let active = true;
      const unlisten = await listen<EngineStatus>('engine-status', event => {
        receivedEvent = true;
        if (active) listener(event.payload);
      });
      void invoke<EngineStatus>('engine_request', {
        method: 'app/engine-status',
        params: {},
      }).then(current => {
        if (active && !receivedEvent) listener(current);
      }).catch(() => undefined);
      return () => { active = false; unlisten(); };
    },
    async subscribeQuestions(listener) {
      let pending: Set<string> | null = new Set();
      const keyOf = (question: EngineQuestion) => `${question.requestId}:${question.generation ?? 0}`;
      const unlisten = await listen<EngineQuestion>('engine-question', event => {
        pending?.add(keyOf(event.payload));
        listener(event.payload);
      });
      try {
        for (const question of await invoke<EngineQuestion[]>('pending_engine_questions')) {
          if (!pending.has(keyOf(question))) listener(question);
        }
      } catch { /* Older native hosts may not have the snapshot command. */ }
      pending = null;
      return unlisten;
    },
    answerQuestion: (requestId, answer, generation) => invoke<void>('question_answer', { requestId, expectedGeneration: generation ?? null, answer }),
    answerSecret: (sessionId, requestId, secret) => invoke<void>('question_secret_answer', { sessionId, requestId, secret }),
    decideApproval: (approvalId, outcome, sessionId, feedback) => invoke<void>('approval_decide', { approvalId, outcome, sessionId, feedback }),
    // `browse_folders` of the Tauri host (apps/hoh-desktop, u4): T3's folder list for "Add project".
    browseFolders: input => invoke<FolderListing>('browse_folders', { partialPath: input.partialPath, cwd: input.cwd ?? null }),
    newProjectsRoot: () => invoke('new_projects_root'),
    createNamedProject: name => invoke('create_named_project', { name, slug: newProjectFolderName(name) }),
    scanAgentSessionProjects: () => invoke('scan_agent_session_projects'),
    listProjectEntries: input => invoke('project_list_entries', input),
    searchProjectContents: input => invoke('project_search_contents', { input }),
    readProjectFile: input => invoke('project_read_file', input),
    readProjectIcon: input => invoke('project_read_icon', input),
    saveProjectPlan: input => invoke('project_save_plan', input),
    writeProjectFile: input => invoke('project_write_file', { input }),
    availableProjectEditors: () => invoke('project_available_editors'),
    openProjectEditor: input => invoke('project_open_in_editor', input),
  };
}
