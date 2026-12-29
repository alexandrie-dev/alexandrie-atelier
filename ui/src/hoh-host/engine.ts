// What the HoH host needs from the engine: the same methods and notifications the current window
// uses (ui/src/screens/chat/transport.ts), reached through the Tauri bridge (tauri.ts) or a fake in tests.
import type { EnvironmentPlatform } from './config.ts';

import type { AgentSessionProjectCandidate, EditorId, ProjectListEntriesResult, ProjectReadFileResult, ProjectSearchContentsInput, ProjectSearchContentsResult, ProjectWriteFileResult } from '@t3tools/contracts';
import type { WorkspaceGitMutation, WorkspaceGitQuery } from './workspace-git.ts';
import type { ApprovalPending, WindowTerminalParams, WindowTerminalResult } from '../protocol.ts';

export interface EngineNotification { readonly method: string; readonly params: any }
export type EngineStatus = {
  readonly state: 'starting' | 'ready' | 'unavailable' | 'restarting' | 'stopped' | 'failed';
  readonly message?: string;
  readonly reason?: 'start' | 'initialize' | 'stop';
};
export type Unsubscribe = () => void;

/** `user-question/ask` (crates/hoh-protocol/src/sdk.rs), as the native host forwards it. */
export interface LocalizedText { readonly en: string; readonly [locale: string]: string | undefined }
export interface EngineQuestionIntent {
  readonly kind: string;
  readonly approve?: string;
  readonly reject?: string;
  readonly subject?: { readonly name: string; readonly icon?: string };
  readonly display?: { readonly question: LocalizedText; readonly detail?: LocalizedText; readonly approve?: LocalizedText };
}
export interface EngineQuestion {
  readonly requestId: string;
  readonly sessionId: string;
  readonly generation?: number;
  readonly questions: ReadonlyArray<{
    readonly id: string; readonly question: string; readonly detail?: string; readonly header?: string;
    readonly options?: ReadonlyArray<{ readonly label: string; readonly description?: string }>;
    readonly multiSelect?: boolean;
    readonly intent?: EngineQuestionIntent;
  }>;
}
export type EngineQuestionAnswer =
  | { readonly answers: ReadonlyArray<{ readonly id: string; readonly selected: string[]; readonly custom?: string }>; readonly attachmentReceipt?: string }
  | { readonly cancelled: true };

/** What the person decided about a permission request. The engine alone sets the other outcomes. */
export type ApprovalDecision = 'allowed-once' | 'allowed-for-session' | 'rejected' | 'cancelled';

export interface KeybindingsFileSnapshot {
  readonly path: string;
  readonly revision: string | null;
  readonly contents: string | null;
  readonly readError?: string;
}

export interface KeybindingsDisk {
  read(): Promise<KeybindingsFileSnapshot>;
  write(revision: string | null, contents: string): Promise<KeybindingsFileSnapshot | null>;
  open(editor: EditorId): Promise<void>;
}

export interface HohEngine {
  readonly keybindingsDisk?: KeybindingsDisk;
  windowTerminal?(input: WindowTerminalParams): Promise<WindowTerminalResult>;
  projectGit?(input: { cwd: string; query: WorkspaceGitQuery }): Promise<unknown>;
  projectGitWrite?(input: {
    cwd: string;
    mutation: WorkspaceGitMutation;
    identity?: { repositoryId: string; checkoutId: string };
  }): Promise<unknown>;
  projectActionRun?(input: ProjectActionRequest): Promise<ProjectActionSnapshot | null>;
  projectActionStatus?(threadId: string, stop?: number): Promise<ProjectActionSnapshot | null>;
  projectWorktree?(input: { cwd: string; request: WorktreeRequest }): Promise<WorktreeCheckout>;
  request(method: string, params: unknown): Promise<any>;
  environmentPlatform?(): Promise<EnvironmentPlatform>;
  /** A conversation-owned visual opens only on the sandboxed preview origin. */
  previewVisual?(input: { readonly sessionId: string; readonly attachmentId: string }): Promise<string>;
  /** Native-only bounded read of a raster, rooted by the native host in this conversation's cwd. */
  readImageAsset?(input: { readonly sessionId: string; readonly path: string }): Promise<LocalImageAsset>;
  readProjectIcon?(input: { readonly cwd: string; readonly path: string | null }): Promise<LocalImageAsset | null>;
  confirmExternalImage?(input: { readonly sessionId: string; readonly path: string }): Promise<LocalImageAsset | null>;
  subscribe(listener: (notification: EngineNotification) => void): Promise<Unsubscribe>;
  pendingApprovals?(): Promise<readonly ApprovalPending[]>;
  subscribeStatus?(listener: (status: EngineStatus) => void): Promise<Unsubscribe>;
  subscribeQuestions?(listener: (question: EngineQuestion) => void): Promise<Unsubscribe>;
  answerQuestion?(requestId: string, answer: EngineQuestionAnswer, generation?: number): Promise<void>;
  answerSecret?(sessionId: string, requestId: string, secret: string | null): Promise<void>;
  /** The permission request of the assistant, answered in the chat. */
  decideApproval?(approvalId: string, decision: ApprovalDecision, sessionId?: string, feedback?: string): Promise<void>;
  /**
   * Folders under a typed path, for T3's "Add project" (its `filesystem.browse`, apps/server
   * WorkspaceEntries.browse): `~/` lists the home folder, `~/Pro` the folders of home starting with
   * "Pro". Only folder names; the window sees no files. Without it, a project is added by its full path.
   */
  browseFolders?(input: FolderBrowseInput): Promise<FolderListing>;
  newProjectsRoot?(): Promise<string>;
  createNamedProject?(name: string): Promise<{ readonly workspaceRoot: string; readonly commitError?: string }>;
  /** Local profile scan; returns project paths and counts only, never conversation content. */
  scanAgentSessionProjects?(): Promise<{ readonly candidates: ReadonlyArray<AgentSessionProjectCandidate>; readonly truncated?: boolean }>;
  listProjectEntries?(input: { readonly cwd: string; readonly directoryPath: string }): Promise<ProjectListEntriesResult>;
  searchProjectContents?(input: ProjectSearchContentsInput): Promise<ProjectSearchContentsResult>;
  writeProjectFile?(input: {
    readonly cwd: string;
    readonly path: string;
    readonly contents: string;
    readonly expectedFileRevision: string;
    readonly identity?: Pick<WorktreeCheckout, 'repositoryId' | 'checkoutId'>;
  }): Promise<ProjectWriteFileResult>;
  readProjectFile?(input: { readonly cwd: string; readonly path: string; readonly allowMissing: boolean; readonly externalPreview?: true }): Promise<ProjectReadFileResult>;
  saveProjectPlan?(input: { readonly cwd: string; readonly path: string; readonly contents: string }): Promise<{ readonly relativePath: string }>;
  availableProjectEditors?(): Promise<readonly EditorId[]>;
  openProjectEditor?(input: {
    readonly cwd: string;
    readonly path: string;
    readonly editor: EditorId;
    readonly position?: { readonly line?: number; readonly column?: number };
  }): Promise<void>;
}

export interface ProjectActionRequest {
  readonly threadId: string;
  readonly name: string;
  readonly command: string;
  readonly projectRoot: string;
  readonly cwd: string;
  readonly identity?: Pick<WorktreeCheckout, 'repositoryId' | 'checkoutId'>;
}

export interface ProjectActionSnapshot {
  readonly id: number;
  readonly name: string;
  readonly cwd: string;
  readonly status: 'running' | 'stopping' | 'stopped' | 'exited' | 'failed';
  readonly output: string;
  readonly truncated: boolean;
  readonly exitCode: number | null;
  readonly error: string | null;
}

export type WorktreeRequest =
  | { type: 'create'; threadId: string; baseRef: string; branch?: string }
  | { type: 'reuse'; worktreePath: string; branch?: string }
  | { type: 'remove'; threadId: string; worktreePath: string; identity: Pick<WorktreeCheckout, 'repositoryId' | 'checkoutId'> };

export interface WorktreeCheckout {
  readonly path: string;
  readonly branch: string | null;
  readonly head?: string | null;
  readonly repositoryId: string;
  readonly checkoutId: string;
}

export interface LocalImageAsset {
  readonly dataBase64: string;
  readonly mimeType: 'image/gif' | 'image/jpeg' | 'image/png' | 'image/webp';
  readonly sizeBytes: number;
  readonly sourcePath: string;
  readonly fileRevision: string;
  readonly decodeProfile: {
    readonly canvasPixels: number;
    readonly decodedFramePixels: number;
    readonly animationPixelsPerSecond: number;
    readonly frameCount: number;
  };
}

export interface FolderBrowseInput { readonly partialPath: string; readonly cwd?: string }
export interface FolderListing {
  readonly parentPath: string;
  readonly entries: ReadonlyArray<{ readonly name: string; readonly fullPath: string }>;
}

/** `hoh/executor/access/get` (the engine's contract): the mode asked for and the one in effect. */
export type AccessMode = 'confirm' | 'auto-accept-edits' | 'auto' | 'full';
