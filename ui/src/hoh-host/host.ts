import { assistantDraft, assistantId, assistantModel } from './voice-assistant.ts';
import { computerBrief } from './hands.ts';
// The HoH host: T3's server methods (WsRpcGroup) answered by the HoH engine.
// Handshake: server.getConfig / subscribeServerConfig / probe / getSettings / updateSettings.
// Chats: orchestration.subscribeShell (the list), subscribeThread / getThreadProjection (one chat),
// launchThread and dispatchCommand (new chat, send, Stop, permission and question answers, mode, model),
// forceStopThread. A thread change is sent as a fresh snapshot of that thread, which T3's client applies
// whole (client-runtime/src/state/threads.ts `applyItemLocked`), plus `thread.updated` for the list.
// Projects: T3's "No project" (the engine's default folder), listed once a chat is in it or once T3 asks for it
// (`projects.ensureScratch`), so an engine without chats is a fresh workspace and T3 opens its welcome page;
// and folders the person adds ("Add project", `projects.mutate`), listed through `filesystem.browse`. A chat
// in a folder project works in that folder: the host sets it with the same engine request as the current
// window's folder choice (`session/working-directory/set`), before the first message. Folder projects and
// which project each chat is in are kept in the window's storage, so they survive a restart; a chat whose
// history names a project's folder (`working-directory/change`) is put in that project.
// The composer (HOH-41): `/` and `$` are what Claude declares for the composer's folder (`server.refreshProviders`
// with a cwd answers T3's workspace snapshot from `hoh/executor/commands`; "Add project" tells the engine the folder,
// `hoh/workspace/add`, so both answer before the project's first chat); `@` lists a folder project's files
// (`projects.searchEntries` → `hoh/workspace/entries`, nothing for "No project"); pictures are checked and kept
// (`assets.persistChatAttachments`) until their message goes to the engine with them (`session/prompt`).
import { NEVER_CHECKED } from './provider-check-time.ts';
import { addressedTurnEnd } from './history-window-range.ts';
import { WorkspaceGit, type GitOwner, type WorkspaceGitMutation } from './workspace-git.ts';
import { WorkspaceTerminals } from './workspace-terminals.ts';
import {
  accessModeOf, CLAUDE_INSTANCE_ID, CODEX_INSTANCE_ID, EXECUTOR_INSTANCES, FULL_ACCESS_EXECUTORS, FULL_ACCESS_LABELS, HOH_ENVIRONMENT_ID, HOH_EXECUTORS,
  claudeProvider, codexAccessMode, codexEffortOf, codexProvider, codexServiceTierOf, defaultClaudeModel, defaultCodexModel, effortOf,
  fullAccessModel, fullAccessProvider, isAccessMode, isFullAccessExecutor, isHohExecutor, KEYBINDINGS_LOCATION,
  listedClaudeModel, listedCodexModel, presentProvider, runtimeModeOf, serverConfig, serverSettings,
  RUNTIME_MODES, type EnvironmentPlatform, type FullAccessExecutor, type HarnessDiscovery,
  type HohAccessMode, type HohExecutor, type T3InteractionMode, type T3RuntimeMode,
} from './config.ts';
import { usagePricing, usageSummary, type UsageSummaryInput } from './usage.ts';
import { ChatTitleContextUnavailable, generatedTitleCandidate, isPhotoOnlyTitleContext, openingChatTitle, photoChatFallbackTitle, supportsHarnessTitle, titleGenerationPrompt, titleSource, type ChatTitleMessage } from './chat-title.ts';
import type { EngineNotification, EngineQuestion, EngineQuestionAnswer, HohEngine, LocalImageAsset, WorktreeRequest } from './engine.ts';
import type { AssetResource, LaunchEditorInput, OrchestrationV2ThreadLaunchWorkspaceStrategy, TerminalOpenInput, ThreadPullRequestKey, VcsRemoveWorktreeInput } from '@t3tools/contracts';
import {
  pullRequestRepository, readPullRequestLinks, readRepositoryRemotes, samePullRequest, verifyPullRequest,
} from './pull-request-links.ts';
import {
  attachmentIdPattern, base64Of, bytesOfBase64, FILE_CHUNK_BYTES, journalFiles, journalQueuedPrompt, MAX_ATTACHMENTS,
  MAX_TOTAL_FILE_BYTES, MAX_TOTAL_IMAGE_BYTES, readUploads, searchAnswer, skillPreviewRequest, skillsAsCommands,
  stripAttachedImageReferences, UPLOAD_PATH, UPLOAD_TTL_MS, uploadSlot, workspaceSnapshot,
  type FileAttachmentReference, type KeptAttachment, type KeptImage, type ShownFile, type UploadSlot,
} from './composer.ts';
import { englishError, hostFailure, SESSION_WRITE_LEASE_UNAVAILABLE } from './errors.ts';
import { projectFileHandlers } from './project-files.ts';
import { expandLocalPromptContext, type ChatContextReference } from './prompt-context.ts';
import { folderProject, HOH_PROJECT_ID, hohProject, NO_PROJECT_TITLE, ThreadModel, type FolderProject, type HomeEntry, type Item, type NativeSubagentTimeline, type ShownAttachment } from './threads.ts';
import { readProjectFaviconPath, readProjectIcon } from './project-icon.ts';
import { isNativeSubagentThreadId, nativeSubagentRoute } from './native-subagents.ts';
import { delegatedMessageId, delegatedThreadId } from './delegated-tasks.ts';
import type { ExecutorAccessGetResult, ExecutorPromptSuggestionResult, SessionChatTitle, SessionChatTitleSetResult, SessionDelegatedCompletionWakeResult, SessionForkForEditResult, SessionImportResult, SessionImportScanResult, SessionImportSource, SessionSummary } from '../protocol.ts';
import { RpcFailure, type Handlers, type StreamSink } from './wire.ts';
import { lanDescriptor } from './http.ts';
import { readDurabilityWarning, readThreadWorktree, ThreadMetadataStore, threadTag, type ThreadMetadata, type ThreadOrganization, type ThreadWorktree } from './thread-metadata.ts';
import { applyPendingWindowTransfer, mergeProjectSnapshots, STORAGE_CORRUPT_BACKUP_KEY, STORAGE_KEY, STORAGE_WARNING_EVENT } from './local-transfer.ts';
import {
  isSecretaryThreadId, readSecretaryProposal, secretaryPromptPrefix, SECRETARY_THREAD_PREFIX,
  SECRETARY_TITLE, type SecretaryChatApi,
} from './secretary-chat.ts';
import type { FindInput, FindResult } from './thread-search.ts';
import type { CreateHohLocalSettings } from '../t3-entry/local-settings.ts';
import {
  MAX_PLUGIN_BRIEF, pluginAuthoringPrefixes,
  type PluginCreatorApi, type PluginCreatorOptions,
} from './plugin-creator.ts';

export interface HohHostOptions {
  readonly engine: HohEngine;
  readonly platform?: EnvironmentPlatform;
  readonly now?: () => number;
  /** Folder shown as the project root until the engine names one. */
  readonly workspaceRoot?: string;
  /** Delay that groups a burst of changes (stream chunks) into one snapshot. */
  readonly throttleMs?: number;
  /** Where folder projects are kept between runs (the window's localStorage by default; null: not kept). */
  readonly storage?: HohStorage | null;
  readonly createLocalSettings?: CreateHohLocalSettings;
  /** The engine may still be starting when the window asks (its handshake takes seconds): the first reads are repeated this often, and this many times, until it answers. */
  readonly loadRetryMs?: number;
  readonly loadRetries?: number;
  /** Test seam for the bounded race between optimistic media rendering and draft registration. */
  readonly localImageContextGraceMs?: number;
}

export interface HohStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

const SEND_ATTEMPTS_KEY = 'hoh-host.send-attempts.v1';
interface PromptSuggestion { runId: string; text: string }
interface PromptSuggestionWatch { sinks: Set<StreamSink>; value: PromptSuggestion | null }
interface PromptSuggestionSample {
  runId: string;
  turnEndSeq: number;
  generation: number;
  value: PromptSuggestion | null;
}
interface SendAttempt {
  threadId: string;
  messageId: string;
  text: string;
  executor: string;
  hasAttachments: boolean;
  request?: Record<string, unknown>;
  pending: boolean;
  visible: boolean;
  failureCode?: typeof SESSION_WRITE_LEASE_UNAVAILABLE;
}

interface PreparedMessageEdit {
  blocks: unknown[];
  shown: ShownAttachment[];
  authoringPrefix?: string;
  context: Awaited<ReturnType<typeof expandLocalPromptContext>>;
}

interface HomeDisposition {
  /** Run ordinal is stable when the engine history is replayed after a restart. */
  turnOrdinal: number;
  state: 'waiting' | 'done';
  markedAt?: number;
  /** This exact turn entered Home because its durable history ended mid-run, not because the person pressed Stop. */
  interrupted?: boolean;
  /** This exact turn was deliberately stopped by the person; it is not a crash-recovery placeholder. */
  stopped?: boolean;
}

/** The reasoning level goes to the engine as `effort` of `session/prompt` (agreed with the engine's writer). */
const effortParam = (effort: string | null) => effort ? { effort } : {};
const lanId = (value: unknown) => typeof value === 'string' && /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/i.test(value);
const lanText = (message: { text?: unknown; context?: { records?: unknown[] }; attachments?: unknown[] } | undefined) =>
  typeof message?.text === 'string' && message.text.length <= 64 * 1024 && !!message.text.trim()
    && !message.attachments?.length && !message.context?.records?.length;
const isInteractionMode = (value: unknown): value is T3InteractionMode => value === 'default' || value === 'plan';
const interactionModeOf = (value: unknown): T3InteractionMode => {
  if (value === undefined) return 'default';
  if (isInteractionMode(value)) return value;
  throw new Error('Unknown interaction mode.');
};

export { STORAGE_KEY, STORAGE_CORRUPT_BACKUP_KEY, STORAGE_WARNING_EVENT } from './local-transfer.ts';
export const CHAT_TITLE_SETTINGS_KEY = 'hoh-host.chat-titles.enabled.v1';
const SIDE_CHAT_PLACEHOLDER = 'Side chat';
const PLACEHOLDER_ROOT = '~/Documents/HoH';
const LOCAL_IMAGE_BYTES = 20 * 1024 * 1024;
const PROJECT_ICON_BYTES = 1024 * 1024;
const PROJECT_ICON_URL_LIMIT = 64;
const LOCAL_IMAGE_TYPES = new Set(['image/gif', 'image/jpeg', 'image/png', 'image/webp']);
const LOCAL_IMAGE_MAX_RETAINED_BYTES = 128 * 1024 * 1024;
const LOCAL_IMAGE_MAX_RETAINED_ENTRIES = 64;
const LOCAL_IMAGE_THREAD_MAX_RETAINED_BYTES = 64 * 1024 * 1024;
const LOCAL_IMAGE_THREAD_MAX_RETAINED_ENTRIES = 32;
const LOCAL_IMAGE_MAX_CANVAS_PIXELS = 160_000_000;
const LOCAL_IMAGE_THREAD_MAX_CANVAS_PIXELS = 80_000_000;
const LOCAL_IMAGE_MAX_DECODED_FRAME_PIXELS = 400_000_000;
const LOCAL_IMAGE_THREAD_MAX_DECODED_FRAME_PIXELS = 200_000_000;
const LOCAL_IMAGE_MAX_ANIMATION_PIXELS_PER_SECOND = 400_000_000;
const LOCAL_IMAGE_THREAD_MAX_ANIMATION_PIXELS_PER_SECOND = 200_000_000;
const LOCAL_IMAGE_REQUEST_CACHE_MAX = 128;
const LOCAL_IMAGE_FAILURE_TTL_MS = 5_000;
const LOCAL_IMAGE_REUSE_MS = 30_000;
const LOCAL_IMAGE_MAX_INFLIGHT = 6;
const LOCAL_IMAGE_THREAD_MAX_INFLIGHT = 3;
const LOCAL_IMAGE_MAX_PENDING_READS = 64;
const LOCAL_IMAGE_CONTEXT_GRACE_MS = 2_000;
const LOCAL_IMAGE_ATTEMPT_MAX = 64;
const LOCAL_IMAGE_GLOBAL_ATTEMPT_MAX = 512;
const LOCAL_IMAGE_ATTEMPT_WINDOW_MS = 10 * 60_000;
const LOCAL_IMAGE_ATTEMPT_THREADS_MAX = LOCAL_IMAGE_GLOBAL_ATTEMPT_MAX;
const LOCAL_IMAGE_THREAD_MAX_IDENTITIES = 256;

type LocalImageUrl = {
  url: string; revision: string; sourcePath: string; sizeBytes: number; threadId: string;
  decodeProfile: LocalImageDecodeProfile;
  requestKeys: Map<string, { cwd: string; readAt: number } | null>;
  confirmedPath?: string;
};
export type LocalImageDecodeProfile = {
  canvasPixels: number; decodedFramePixels: number;
  animationPixelsPerSecond: number; frameCount: number;
};
type LocalImageFailure = { message: string; expiresAt: number };
type LocalImageReservation = {
  threadId: string; reservedBytes: number; replacing: boolean; reservesIdentity: boolean;
};
type LocalImageContextWaiter = {
  resolve: (thread: ThreadModel | undefined) => void;
  graceTimer?: ReturnType<typeof setTimeout>;
};
type LocalImageThreadContext = {
  thread: ThreadModel;
  /** The media RPC won the race with both draft lifecycle RPCs. */
  admittedBeforeRegistration: boolean;
};

class PersistentLocalImageContextError extends Error {}
class LocalImageContextCapacityError extends Error {}
class LocalImageAttemptLimitError extends Error {}

function lruGet<K, V>(map: Map<K, V>, key: K): V | undefined {
  const value = map.get(key);
  if (value === undefined) return undefined;
  map.delete(key);
  map.set(key, value);
  return value;
}

function lruSet<K, V>(map: Map<K, V>, key: K, value: V, maximum: number) {
  map.delete(key);
  map.set(key, value);
  while (map.size > maximum) map.delete(map.keys().next().value!);
}

export function localImageRetentionFits(input: {
  readonly globalBytes: number; readonly globalEntries: number;
  readonly threadBytes: number; readonly threadEntries: number;
  readonly replacedBytes: number; readonly replacing: boolean; readonly sizeBytes: number;
}) {
  const addedEntries = input.replacing ? 0 : 1;
  return input.globalEntries + addedEntries <= LOCAL_IMAGE_MAX_RETAINED_ENTRIES
    && input.globalBytes - input.replacedBytes + input.sizeBytes <= LOCAL_IMAGE_MAX_RETAINED_BYTES
    && input.threadEntries + addedEntries <= LOCAL_IMAGE_THREAD_MAX_RETAINED_ENTRIES
    && input.threadBytes - input.replacedBytes + input.sizeBytes <= LOCAL_IMAGE_THREAD_MAX_RETAINED_BYTES;
}

export function localImageDecodeRetentionFits(input: {
  readonly global: LocalImageDecodeProfile;
  readonly thread: LocalImageDecodeProfile;
  readonly replaced: LocalImageDecodeProfile;
  readonly incoming: LocalImageDecodeProfile;
}) {
  const after = (scope: LocalImageDecodeProfile, maximum: LocalImageDecodeProfile) =>
    scope.canvasPixels - input.replaced.canvasPixels + input.incoming.canvasPixels <= maximum.canvasPixels
    && scope.decodedFramePixels - input.replaced.decodedFramePixels + input.incoming.decodedFramePixels <= maximum.decodedFramePixels
    && scope.animationPixelsPerSecond - input.replaced.animationPixelsPerSecond + input.incoming.animationPixelsPerSecond <= maximum.animationPixelsPerSecond;
  return after(input.global, {
    canvasPixels: LOCAL_IMAGE_MAX_CANVAS_PIXELS,
    decodedFramePixels: LOCAL_IMAGE_MAX_DECODED_FRAME_PIXELS,
    animationPixelsPerSecond: LOCAL_IMAGE_MAX_ANIMATION_PIXELS_PER_SECOND,
    frameCount: Number.MAX_SAFE_INTEGER,
  }) && after(input.thread, {
    canvasPixels: LOCAL_IMAGE_THREAD_MAX_CANVAS_PIXELS,
    decodedFramePixels: LOCAL_IMAGE_THREAD_MAX_DECODED_FRAME_PIXELS,
    animationPixelsPerSecond: LOCAL_IMAGE_THREAD_MAX_ANIMATION_PIXELS_PER_SECOND,
    frameCount: Number.MAX_SAFE_INTEGER,
  });
}

function windowStorage(): HohStorage | null {
  try { return (globalThis as { localStorage?: HohStorage }).localStorage ?? null; } catch { return null; }
}
// A Windows project may be a drive path or UNC share, including the canonical forms returned by the engine.
const WINDOWS_FOLDER = /^(?:(?:\\\\\?\\)?[A-Z]:[\\/]|(?:\\\\\?\\UNC\\|[\\/]{2}(?![?.][\\/]))[^\\/]+[\\/][^\\/]+)/i;
const WINDOWS_DRIVE_ROOT = /^((?:\\\\\?\\)?[A-Z]:[\\/])[\\/]*$/i;

function isProjectFolderPath(root: string, windows: boolean): boolean {
  const absolute = windows ? WINDOWS_FOLDER.test(root) : root.startsWith('/');
  return absolute || root === '~' || root.startsWith('~/') || (windows && root.startsWith('~\\'));
}

/** A folder path as T3 compares them: no trailing separator except on a filesystem root. */
function folderPath(value: unknown): string {
  if (typeof value !== 'string') return '';
  if (value.startsWith('/') || !WINDOWS_FOLDER.test(value)) {
    return value.length > 1 ? value.replace(/\/+$/, '') || '/' : value;
  }
  return value.match(WINDOWS_DRIVE_ROOT)?.[1] ?? value.replace(/[\\/]+$/, '');
}
/** Rebase T3's eagerly joined relative Markdown path once the draft's real cwd replaces its placeholder. */
function localImagePathAtRoot(path: string, requestedRoot: string, authoritativeRoot: string): string {
  const from = folderPath(requestedRoot);
  const to = folderPath(authoritativeRoot);
  if (!from || !to || from === to) return path;
  if (path === from) return to;
  if (path.startsWith(`${from}/`) || path.startsWith(`${from}\\`)) return to + path.slice(from.length);
  return path;
}
const titleOf = (root: string) => WINDOWS_DRIVE_ROOT.test(root) ? root
  : root.split(!root.startsWith('/') && WINDOWS_FOLDER.test(root) ? /[\\/]/ : '/').filter(Boolean).at(-1) ?? root;
const timeOf = (value: unknown) => typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;
const executorOf = (instanceId: unknown): HohExecutor =>
  HOH_EXECUTORS.find(executor => EXECUTOR_INSTANCES[executor] === instanceId) ?? 'claude';
const instanceOf = (executor: HohExecutor) => EXECUTOR_INSTANCES[executor];

function runningInteractionMode(session: { runningInteractionMode?: unknown; runningRuntimeMode?: unknown }): T3InteractionMode | null {
  if (isInteractionMode(session.runningInteractionMode)) return session.runningInteractionMode;
  return session.runningRuntimeMode == null ? null : session.runningRuntimeMode === 'plan' ? 'plan' : 'default';
}

function requirePromptBinding(thread: ThreadModel) {
  if (!thread.bindingKnown && !thread.builtin) throw new Error('Conversation executor and access mode are unavailable.');
}

const fullAccessRequired = (executor: FullAccessExecutor) => `Choose Full access in the composer to use ${FULL_ACCESS_LABELS[executor]}.`;
const exactMode = (value: unknown): HohAccessMode | null => value === 'plan' ? 'confirm' : value === 'acceptEdits' ? 'auto-accept-edits' : ['confirm', 'auto-accept-edits', 'auto', 'full'].includes(String(value)) ? value as HohAccessMode : null;
/** What the executor is actually running wins over a requested mode waiting for the next turn. */
const effectiveSessionMode = (session: any, fallback: HohAccessMode): HohAccessMode =>
  exactMode(session?.runningRuntimeMode) ?? exactMode(session?.running)
  ?? exactMode(session?.runtimeMode) ?? exactMode(session?.mode) ?? fallback;

// Leave the desktop bridge's 64-slot send queue available to the visible chat and user actions.
const INVENTORY_READERS = 4;
interface ListedBinding {
  updatedAt: number;
  confirmed: boolean;
  openRead?: Promise<void>;
  fallback?: ListedBinding;
  retryAfterFailure?: boolean;
}
function newSessionInventory() {
  return {
    restoringApprovals: undefined as Set<string> | null | undefined,
    checks: new WeakMap<ThreadModel, ListedBinding>(),
    queue: new Map<ThreadModel, ListedBinding>(),
    readers: 0,
  };
}

const PAGE = 1000;
const CODEX_TITLE_ROUTE_WAIT_MS = 2000;
const TIMELINE_ROWS = 80;
const EARLIER_TIMELINE_ROWS = 160;
// Resume cursors are local to the current document. Do not recycle one if the host is re-created in it.
let threadSequence = 0;

interface StreamChange {
  readonly from: number;
  readonly items: Map<string, { item: Item; sequence: number }>;
}

interface ChatTitleEvent {
  data?: SessionChatTitle & { sessionId?: string };
  seq?: number;
}

interface ChatTitleRequest {
  automatic: boolean;
  cancellationId: string;
  result: Promise<string>;
  waiting?: { for: 'turn' | 'route'; wake: () => void };
}

interface JournalRead {
  readonly generation: number;
  afterSeq: number | undefined;
  ready: boolean;
  pending?: Promise<void>;
  retryTimer?: ReturnType<typeof setTimeout>;
  kimiRecoveryAttempts?: number;
  legacyChatTitle?: ChatTitleEvent;
  notifications: ({ notification: EngineNotification; at: number } | { requestId: string })[];
  watermarks: { index: number; seq: number }[];
  delivered: number;
  watermark: number;
}
const THREAD_ORGANIZATION_COMMANDS = new Set([
  'thread.visit', 'thread.mark-unread', 'thread.settle', 'thread.unsettle', 'thread.auto-settle', 'thread.auto-settle.set',
  'thread.active.reorder', 'thread.tag.set', 'thread.snooze', 'thread.unsnooze',
]);
const loadThreadSearch = () => import('./thread-search.ts');

function dispatchError(command: Record<string, any>, message: string) {
  return new RpcFailure({
    _tag: 'OrchestrationV2DispatchCommandError', commandId: String(command.commandId ?? 'unknown'), commandType: String(command.type ?? 'unknown'), message,
  });
}
const errorText = (error: unknown) => englishError(error);
type WorktreeStrategy = Exclude<OrchestrationV2ThreadLaunchWorkspaceStrategy, { type: 'root' }>;
const localImageContextUnknown = (error: unknown) =>
  !(error instanceof PersistentLocalImageContextError)
  && /conversation project folder is unknown/i.test(errorText(error));

/** T3's answers (`{ [questionId]: value | values }`, values are option labels or typed text) in the engine's form. */
export function questionAnswer(question: EngineQuestion | undefined, answers: Record<string, unknown>): Extract<EngineQuestionAnswer, { answers: unknown }> {
  return {
    answers: Object.entries(answers).map(([id, value]) => {
      const labels = new Set((question?.questions.find(entry => entry.id === id)?.options ?? []).map(option => option.label));
      const values = (Array.isArray(value) ? value : [value]).filter((entry): entry is string => typeof entry === 'string' && entry.length > 0);
      const selected = values.filter(entry => labels.has(entry));
      const custom = values.filter(entry => !labels.has(entry)).join('\n');
      return { id, selected, ...(custom ? { custom } : {}) };
    }),
  };
}

/** Same scoped draft key as T3's `questionAttachmentDraftId`. */
function questionDraftKey(question: EngineQuestion, questionId: string) {
  return `${encodeURIComponent(JSON.stringify(HOH_ENVIRONMENT_ID))}:question-${encodeURIComponent(JSON.stringify(question.sessionId))}-${encodeURIComponent(JSON.stringify([question.requestId, questionId]))}`;
}

export class HohHost {
  private readonly projectIconUrls = new Map<string, { url: string; revision: string }>();
  private readonly engine: HohEngine;
  private readonly platform: EnvironmentPlatform | undefined;
  private readonly now: () => number;
  private readonly throttleMs: number;
  private readonly loadRetryMs: number;
  private readonly loadRetries: number;
  private readonly localImageContextGraceMs: number;
  private stopped = false;
  private readonly threads = new Map<string, ThreadModel>();
  private readonly trashedChats = new Map<string, { entryId: string; id: string; title: string; createdAt: number; projectId: string; archivedAt: number | null }>();
  private sessionDiagnostics: { id?: string; state: string; recoveryCandidates?: { copyNumber: number; version: string; createdAt: number; formatVersion: number; sizeBytes: number }[] }[] = [];
  private sessionListFailure: string | undefined;
  private sessionInventoryGeneration = 0;
  private sessionInventory = newSessionInventory();
  private inventorySavePending = false;
  private readonly sessionRetryInFlight = new Map<number, Promise<void>>();
  private readonly secretaryContexts = new Map<string, { revision: string; prefix: string }>();
  private pluginAuthoringPrefixes: readonly string[] = [];
  private readonly projectTrustRevisions = new Map<string, number>();
  /** Rows restored before the engine answers; its list/history replaces their cached metadata once available. */
  private readonly restored = new Set<string>();
  /** Histories already peeked successfully during startup; a cached row is retried until its log is readable. */
  private readonly peeked = new Set<string>();
  private peekInFlight: Promise<void> | undefined;
  private peekAgain = false;
  private peekScheduled = false;
  /** Last-known rows wait here until `access/get` supplies their real runtime mode. */
  private readonly savedSessions: any[] = [];
  private readonly loading = new Map<string, Promise<ThreadModel | undefined>>();
  private readonly durabilityChecks = new Map<string, {
    thread: ThreadModel;
    timer?: ReturnType<typeof setTimeout>;
    inFlight: boolean;
    tail?: { fromSeq: number; throughSeq: number };
  }>();
  private durabilityRetryMs = 5000;
  private readonly hydratedDurabilityWarnings = new WeakSet<ThreadModel>();
  private readonly journals = new WeakMap<ThreadModel, JournalRead>();
  private readonly provisionalTailReads = new WeakMap<ThreadModel, Promise<ThreadModel | null>>();
  private readonly kimiHistoryRecovery = new WeakSet<ThreadModel>();
  private readonly kimiUnconfirmedSends = new WeakMap<ThreadModel, Map<string, unknown>>();
  private readonly reconnectingQueues = new WeakMap<ThreadModel, Set<string>>();
  private readonly resumedSessions = new Set<string>();
  private readonly resumingSessions = new Map<string, Promise<void>>();
  private readonly sendAttempts = new Map<string, SendAttempt>();
  private readonly delegatedRequests = new Map<string, { signature: string; sending: Promise<void> }>();
  private readonly questions = new Map<string, EngineQuestion>();
  private readonly questionsWithAttachments = new WeakSet<EngineQuestion>();
  private readonly questionGenerations = new Map<string, number>();
  private readonly shellSinks = new Set<StreamSink>();
  private readonly shellCompletionSinks = new Set<StreamSink>();
  private readonly lifecycleSinks = new Set<StreamSink>();
  private readonly threadSinks = new Map<string, Set<StreamSink>>();
  private readonly promptSuggestionWatches = new Map<string, PromptSuggestionWatch>();
  private readonly promptSuggestionSamples = new WeakMap<ThreadModel, PromptSuggestionSample>();
  private readonly sinkSequences = new WeakMap<StreamSink, number>();
  private readonly boundedSinks = new WeakSet<StreamSink>();
  private readonly timelineStarts = new WeakMap<ThreadModel | NativeSubagentTimeline, number>();
  private readonly addressedHistoryCursors = new WeakMap<ThreadModel | NativeSubagentTimeline, Map<string, Set<number>>>();
  private readonly nativeSubagentSequences = new WeakMap<NativeSubagentTimeline, { revision: string; sequence: number }>();
  private readonly threadSequences = new WeakMap<ThreadModel, number>();
  private readonly streamChanges = new Map<string, StreamChange>();
  private readonly configSinks = new Set<StreamSink>();
  private readonly dirty = new Set<string>();
  private flushTimer: ReturnType<typeof setTimeout> | undefined;
  private sequence = 0;
  private homeDirty = false;
  private homeVersion = 0;
  private sessionsKnown = false;
  private readonly homeListeners = new Set<() => void>();
  private readonly git: WorkspaceGit;
  private readonly terminals?: WorkspaceTerminals;
  private readonly discoveries: Record<HohExecutor, HarnessDiscovery | null> = { claude: null, codex: null, pi: null, kimi: null };
  private readonly discoveryFailures: Partial<Record<HohExecutor, string>> = {};
  private readonly checkedAt: Partial<Record<HohExecutor, string>> = {};
  private readonly discoveryGeneration = { claude: 0, codex: 0, pi: 0, kimi: 0 };
  private readonly discoveryInFlight: Partial<Record<HohExecutor, { explicit: boolean; promise: Promise<HarnessDiscovery | null> }>> = {};
  /** T3's "default permissions" setting: every fresh thread records Full in the engine before its first prompt. */
  private defaultMode: HohAccessMode = 'full';
  private selectedExecutor: HohExecutor = 'claude';
  /** A server-settings choice is deliberate and must not be replaced by the clean-profile fallback. */
  private providerSelectionExplicit = false;
  /** The model the engine runs new chats with (`hoh/executor/select`), once known. */
  private selectedModel: string | null = null;
  private mode: HohAccessMode | null = null;
  private accessError: string | null = 'Executor access mode has not been read yet.';
  /** A startup access/get captured before a person's later choice must not overwrite that particular field. */
  private modeRevision = 0;
  private readonly sessionAccessRevision = new Map<string, number>();
  private readonly sessionAccessApplied = new Map<string, number>();

  private nextSessionAccessRevision(sessionId: string): number {
    const next = (this.sessionAccessRevision.get(sessionId) ?? 0) + 1;
    this.sessionAccessRevision.set(sessionId, next);
    return next;
  }
  private modelRevision = 0;
  /** Sessions for which the engine returned a concrete executor binding and per-session mode. */
  private readonly sessionAccessKnown = new Set<string>();
  private readonly notificationAccess = new Map<string, Promise<void>>();
  /** Rows published before their provider catalog arrived are reconciled when discovery completes. */
  private readonly catalogPending = new Set<string>();
  /** Only the newest global access/get may publish either success or failure. Lost engines and
   * an explicit access/set invalidate every read begun against the older state. */
  private accessGeneration = 0;
  /** A reply from an access/set sent to a process that has since gone away is never authoritative. */
  private accessProcessGeneration = 0;
  private engineReconnecting = false;
  private settingsOverrides: Record<string, unknown> = {};
  private readonly localSettings?: ReturnType<CreateHohLocalSettings>;
  private autoTitlesEnabled = true;
  private readonly titleSettingListeners = new Set<() => void>();
  private automaticTitleCancellationId?: string;
  private automaticTitleCancellation?: Promise<void>;
  private readonly titleRequests = new Map<string, ChatTitleRequest>();
  private workspaceRoot: string;
  private workspaceKnown = false;
  private availableEditors: Awaited<ReturnType<NonNullable<HohEngine['availableProjectEditors']>>> = [];
  private newProjectsRoot = '';
  /** Whether the "No project" project is in the list (see the head of this file). */
  private projectShown = false;
  private readonly storage: HohStorage | null;
  private readonly threadMetadata: ThreadMetadataStore;
  /** The initial rows are pending until their saved archive state can be read. */
  private deferredSessionCache?: unknown[];
  /** Folders the person added as projects, by project id. */
  private readonly folders = new Map<string, FolderProject>();
  /** The project of each chat the host placed (thread id → project id). */
  private readonly homes = new Map<string, string>();
  private readonly uploads = new Map<string, KeptAttachment>();
  private readonly slots = new Map<string, UploadSlot>();
  private uploadSequence = 0;
  private readonly fileReferences = new Map<string, { file: ShownFile; reference: FileAttachmentReference }>();
  private readonly filePreviews = new Map<string, { url: string; size: number }>();
  private readonly filePreviewReads = new Map<string, Promise<string>>();
  private filePreviewBytes = 0;
  /** Process-local image addresses for the native <img> loader; sent previews outlive T3 deleting their upload slot. */
  private readonly previewUrls = new Map<string, string>();
  /** Upload ids already adopted by a local message: their preview is kept until this window closes. */
  private readonly sentPreviewIds = new Set<string>();
  /** One process-local URL per conversation/canonical path, bounded globally and per conversation. */
  private readonly localImageUrls = new Map<string, LocalImageUrl>();
  /** Repeated broken markdown must not repeatedly cross the native bridge. */
  private readonly localImageFailures = new Map<string, LocalImageFailure>();
  /** Manual refresh tokens are consumed once per exact thread, path, and workspace root. */
  private readonly localImageRefreshTokens = new Map<string, string>();
  private readonly localImageInflight = new Map<string, Promise<LocalImageUrl>>();
  /** Actual bridge calls, successful or not, in a per-conversation sliding window. */
  private readonly localImageAttempts = new Map<string, number[]>();
  private localImageGlobalAttempts: number[] = [];
  /** Worst-case byte/entry reservations are installed before native I/O. */
  private readonly localImageReservations = new Map<string, LocalImageReservation>();
  private readonly localImageReservationWaiters = new Set<() => void>();
  private localImageBytes = 0;
  /** Optimistic T3 drafts ask for their first image before createThread has installed the cwd. */
  private readonly localImageContextWaiters = new Map<string, Set<LocalImageContextWaiter>>();
  /** Context lookup is deduplicated by raw request and bounded before it can allocate a draft waiter. */
  private readonly localImageContextInflight = new Map<string, Promise<LocalImageThreadContext | undefined>>();
  /** A failed create is terminal until its draft subscription closes or creation is retried. */
  private readonly failedLocalImageContexts = new Set<string>();
  private readonly creatingThreads = new Set<string>();
  private readonly creatingEditBranches = new Set<string>();
  /** Durable mapping from an edit operation to its one branch, including uncertain sends. */
  private readonly editOperations = new Map<string, string>();
  /** The skills Claude declared for each folder (its last workspace snapshot): `$name` in a message goes as `/name`. */
  private readonly skillsByFolder = new Map<string, Set<string>>();
  /** The reasoning level each chat was given (T3's model options): kept across Stop, reopening and restarts of the window. */
  private readonly levels = new Map<string, { id: string; value: unknown }[]>();
  private readonly kimiModelPreferences = new Map<string, string>();
  /** T3's per-thread composer interaction mode. */
  private readonly interactions = new Map<string, T3InteractionMode>();
  /** Generated or manually edited titles that supersede the engine's first-message fallback. */
  private readonly titles = new Map<string, string>();
  /** A completed Claude turn waits for the person until they explicitly mark that exact turn done. */
  private readonly deletedThreads = new Set<string>();
  /** Highest session/list generation observed from this engine process, including partial scans. */
  private latestSessionListGeneration = 0;
  private readonly deletingThreads = new Set<string>();
  private readonly homeDispositions = new Map<string, HomeDisposition>();
  /** Last engine-history timestamp classified for Home; a session changed while the window was away is read next start. */
  private readonly homeObservedAt = new Map<string, number>();
  /** Local prompt attempts must not erase the preceding wait before the engine accepts the person's answer. */
  private readonly homePrompts = new Set<string>();
  private readonly continuingHomeThreads = new Set<string>();
  private readonly failedHomePrompts = new Set<string>();
  private readonly startedAt: number;
  private started: Promise<void> | undefined;
  private unsubscribers: (() => void)[] = [];
  /** Every mutation of the engine's global executor/model shares the new-session critical section. */
  private selectionTail: Promise<void> = Promise.resolve();
  private readonly threadStopGenerations = new WeakMap<ThreadModel, number>();
  private readonly stopRequestTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private readonly cancelInFlight = new Map<string, Promise<void>>();
  private readonly delegatedWakesInFlight = new WeakMap<ThreadModel, { idleAnnounced: boolean }>();
  private stopGeneration = 0;
  private readonly kimiPromptSource = globalThis.crypto?.randomUUID?.() ?? `hoh-${Date.now()}-${Math.random()}`;
  private readonly modeGenerations = new Map<string, number>();

  constructor(options: HohHostOptions) {
    this.engine = options.engine;
    this.platform = options.platform;
    this.git = new WorkspaceGit(async (input, query) => {
      if (!this.engine.projectGit) return null;
      await this.start();
      const cwd = folderPath(input);
      const threadWorktree = [...this.threads.values()].some(thread => thread.worktree?.path === cwd && !thread.worktree.removed);
      if (!cwd || (!threadWorktree && !this.folderAt(cwd) && !(this.workspaceKnown && cwd === this.workspaceRoot))) return null;
      return this.engine.projectGit({ cwd, query });
    }, (cwd, mutation, owner) => this.mutateGit(cwd, mutation, owner));
    this.now = options.now ?? Date.now;
    if (this.platform?.os === 'linux' && this.engine.windowTerminal) {
      this.terminals = new WorkspaceTerminals(this.engine.windowTerminal.bind(this.engine), input => this.workspaceTerminalFolder(input), this.now);
    }
    this.throttleMs = options.throttleMs ?? 40;
    this.loadRetryMs = options.loadRetryMs ?? 500;
    this.loadRetries = options.loadRetries ?? 60;
    this.localImageContextGraceMs = options.localImageContextGraceMs ?? LOCAL_IMAGE_CONTEXT_GRACE_MS;
    this.workspaceRoot = options.workspaceRoot ?? PLACEHOLDER_ROOT;
    this.startedAt = this.now();
    this.storage = options.storage === undefined ? windowStorage() : options.storage;
    this.localSettings = options.createLocalSettings?.(this.storage, this.engine.keybindingsDisk);
    this.threadMetadata = new ThreadMetadataStore(this.storage);
    try {
      const previous = JSON.parse(this.storage?.getItem(SEND_ATTEMPTS_KEY) ?? '[]');
      if (Array.isArray(previous)) for (const entry of previous) {
        if (typeof entry?.threadId === 'string' && typeof entry.messageId === 'string'
          && typeof entry.text === 'string' && typeof entry.executor === 'string'
          && typeof entry.hasAttachments === 'boolean') {
          this.sendAttempts.set(entry.messageId, { ...entry, pending: false, visible: true });
        }
      }
    } catch { /* Invalid retry metadata cannot interrupt reading a conversation. */ }

    this.restore();
  }

  // ---- projects kept between runs ----

  private restore() {
    if (!this.storage) this.announceStorageWarning('Atelier cannot access local storage on this device. Window changes are available only for this run and may be lost when the app closes.');
    try { if (this.storage) applyPendingWindowTransfer(this.storage); }
    catch { this.announceStorageWarning('A selected data import could not finish safely. Existing profile data was left unchanged where possible; open Settings → Storage before importing again.'); }
    try {
      const setting = JSON.parse(this.storage?.getItem(CHAT_TITLE_SETTINGS_KEY) ?? 'true');
      this.autoTitlesEnabled = setting !== false && setting?.enabled !== false;
      if (!this.autoTitlesEnabled && typeof setting?.cancellationId === 'string') {
        this.automaticTitleCancellationId = setting.cancellationId || undefined;
      }
    } catch { /* Keep the default. */ }
    let saved: any = null;
    let raw: string | null = null;
    let rawReadFailed = false;
    try { raw = this.storage?.getItem(STORAGE_KEY) ?? null; }
    catch {
      rawReadFailed = true;
      this.announceStorageWarning('Atelier cannot read saved window data on this device. Changes may be available only for this run and may be lost when the app closes.');
    }
    try { if (!rawReadFailed) saved = JSON.parse(raw ?? 'null'); }
    catch {
      // Keep the exact original string before treating the state as empty. This is a
      // best-effort copy in a separate key; never replace the damaged source in place.
      try {
        if (raw !== null && this.storage?.getItem(STORAGE_CORRUPT_BACKUP_KEY) === null) {
          this.storage.setItem(STORAGE_CORRUPT_BACKUP_KEY, raw);
        }
      } catch { /* The source remains untouched when local storage is unavailable. */ }
      this.announceStorageWarning('Atelier could not read saved window data. The original damaged data was kept when possible; open Settings → Diagnostics before continuing.');
    }
    for (const entry of Array.isArray(saved?.projects) ? saved.projects : []) {
      const root = folderPath(entry?.workspaceRoot);
      if (typeof entry?.id !== 'string' || !entry.id || entry.id === HOH_PROJECT_ID || !root) continue;
      const createdAt = timeOf(entry.createdAt) ?? this.startedAt;
      this.folders.set(entry.id, {
        id: entry.id, title: typeof entry.title === 'string' && entry.title.trim() ? entry.title.trim() : titleOf(root), workspaceRoot: root,
        createdAt, updatedAt: timeOf(entry.updatedAt) ?? createdAt, pinnedAt: timeOf(entry.pinnedAt), archivedAt: timeOf(entry.archivedAt),
        faviconPath: readProjectFaviconPath(entry.faviconPath),
        projectIcon: readProjectIcon(entry.projectIcon),
      });
    }
    const threads = saved?.threads && typeof saved.threads === 'object' ? saved.threads : {};
    for (const [threadId, projectId] of Object.entries(threads)) if (typeof projectId === 'string') this.homes.set(threadId, projectId);
    for (const [threadId, options] of Object.entries(saved?.options && typeof saved.options === 'object' ? saved.options : {})) if (Array.isArray(options) && options.length) this.levels.set(threadId, options as any);
    for (const [threadId, value] of Object.entries(saved?.pendingKimiModels ?? {})) {
      const pending = value as { model?: unknown } | null;
      if (typeof pending?.model === 'string' && pending.model) this.kimiModelPreferences.set(threadId, pending.model);
    }
    for (const [threadId, model] of Object.entries(saved?.kimiModelPreferences ?? {})) {
      if (typeof model === 'string' && model) this.kimiModelPreferences.set(threadId, model);
    }
    for (const [threadId, mode] of Object.entries(saved?.interactions && typeof saved.interactions === 'object' ? saved.interactions : {})) if (isInteractionMode(mode)) this.interactions.set(threadId, mode);
    for (const [threadId, title] of Object.entries(saved?.titles && typeof saved.titles === 'object' ? saved.titles : {})) if (typeof title === 'string' && title.trim()) this.titles.set(threadId, title.trim());
    for (const [operationId, branchId] of Object.entries(saved?.editOperations && typeof saved.editOperations === 'object' ? saved.editOperations : {})) {
      if (/^[a-f0-9]{64}$/.test(operationId) && typeof branchId === 'string' && branchId) this.editOperations.set(operationId, branchId);
    }
    for (const [threadId, value] of Object.entries(saved?.homeDispositions && typeof saved.homeDispositions === 'object' ? saved.homeDispositions : {})) {
      const entry = value as Record<string, unknown> | null;
      const turnOrdinal = Number(entry?.turnOrdinal);
      const markedAt = timeOf(entry?.markedAt);
      if (Number.isInteger(turnOrdinal) && turnOrdinal > 0 && (entry?.state === 'waiting' || entry?.state === 'done'))
        this.homeDispositions.set(threadId, {
          turnOrdinal, state: entry.state,
          ...(entry.state === 'done' && markedAt !== null ? { markedAt } : {}),
          ...(entry.interrupted === true ? { interrupted: true } : {}),
          ...(entry.stopped === true ? { stopped: true } : {}),
        });
    }
    for (const [threadId, value] of Object.entries(saved?.homeObservedAt && typeof saved.homeObservedAt === 'object' ? saved.homeObservedAt : {})) {
      const observedAt = Number(value);
      if (Number.isFinite(observedAt) && observedAt > 0) this.homeObservedAt.set(threadId, observedAt);
    }
    if (folderPath(saved?.defaultFolder)) this.workspaceRoot = folderPath(saved.defaultFolder);
    // Version 1 was written while Supervised was the product default. Do not let that browser
    // preference silently override the new Full default; per-session modes still come from engine.
    if (Number(saved?.version) >= 2 && exactMode(saved?.defaultMode)) this.defaultMode = saved.defaultMode;
    this.providerSelectionExplicit = saved?.providerSelectionExplicit === true;
    for (const entry of Array.isArray(saved?.trashedChats) ? saved.trashedChats : []) {
      if (typeof entry?.id === 'string' && entry.id && typeof entry?.title === 'string'
        && Number.isSafeInteger(entry.createdAt) && typeof entry.projectId === 'string') {
        this.trashedChats.set(entry.id, {
          entryId: typeof entry.entryId === 'string' ? entry.entryId : '', id: entry.id,
          title: entry.title, createdAt: entry.createdAt, projectId: entry.projectId,
          archivedAt: timeOf(entry.archivedAt),
        });
      }
    }
    const sessions = Array.isArray(saved?.sessions) ? saved.sessions : [];
    const metadata = this.threadMetadata.readInventory();
    if (metadata) this.restoreSessionCache(sessions, metadata);
    else this.deferredSessionCache = sessions;
  }

  private restoreSessionCache(sessions: readonly any[], metadata: Record<string, ThreadMetadata>) {
    // Last-known-good list rows can appear before the engine's first disk scan,
    // once the window has checked their archive state against saved metadata.
    for (const entry of sessions) {
      const id = typeof entry?.id === 'string' ? entry.id.trim() : '';
      const title = typeof entry?.title === 'string' ? entry.title.trim() : '';
      const createdAt = timeOf(entry?.createdAt);
      const updatedAt = timeOf(entry?.updatedAt);
      if (!id || !title || createdAt === null || updatedAt === null || this.threads.has(id)) continue;
      const projectId = entry?.projectId === HOH_PROJECT_ID || (typeof entry?.projectId === 'string' && this.folders.has(entry.projectId))
        ? entry.projectId : this.homeOf(id);
      const executor: HohExecutor = isHohExecutor(entry?.executor) ? entry.executor : 'claude';
      const model = this.preferredKimiModel(id, executor)
        ?? (typeof entry?.model === 'string' && entry.model.trim() ? entry.model.trim() : this.model(executor));
      const restoredMode = exactMode(entry?.mode) ?? this.defaultMode;
      const savedKind = ['pending', 'automatic', 'manual'].includes(entry?.savedChatTitleKind)
        ? entry.savedChatTitleKind as SessionChatTitle['kind'] : undefined;
      const thread = new ThreadModel({
        id,
        title: savedKind ? title : this.titles.get(id) ?? title,
        automaticTitle: entry?.automaticTitlePending === true ? true : savedKind ? false : undefined,
        createdAt,
        updatedAt,
        model,
        mode: restoredMode,
        executor,
        bindingKnown: false,
        interactionMode: this.interactions.get(id),
        projectId,
      });
      thread.savedChatTitleKind = savedKind;
      if (savedKind && typeof entry.pendingTitleBeforeJournal === 'string') {
        thread.pendingTitleBeforeJournal = entry.pendingTitleBeforeJournal;
      }
      thread.options = this.levels.get(id);
      thread.archivedAt = entry?.archivedAt === null ? null : timeOf(entry?.archivedAt);
      const stats = entry?.homeProjectStats;
      if (Number.isSafeInteger(stats?.prompts) && stats.prompts >= 0) {
        const { prompts, peakContextTokens, reportedCostUsd } = stats;
        thread.homeProjectStats = {
          prompts,
          ...(Number.isSafeInteger(peakContextTokens) && peakContextTokens >= 0 ? { peakContextTokens } : {}),
          ...(Number.isFinite(reportedCostUsd) && reportedCostUsd >= 0 ? { reportedCostUsd } : {}),
        };
      }
      if (typeof entry?.pluginCreator === 'boolean') thread.pluginCreator = entry.pluginCreator;
      this.applyThreadMetadata(thread, metadata[id] ?? {});
      this.threads.set(id, thread);
      this.restored.add(id);
    }
    if ([...this.threads.values()].some(thread => thread.projectId === HOH_PROJECT_ID)) this.projectShown = true;
  }

  private readSideChat(value: unknown) {
    if (!value || typeof value !== 'object') return undefined;
    const { parentSessionId, seedEndSeq } = value as Record<string, unknown>;
    if (typeof parentSessionId !== 'string' || !parentSessionId || typeof seedEndSeq !== 'number'
      || !Number.isSafeInteger(seedEndSeq) || seedEndSeq < 0) return undefined;
    return { parentSessionId, seedEndSeq };
  }

  readonly chatTitles = {
    getEnabled: () => this.autoTitlesEnabled,
    getCancellationPending: () => !this.autoTitlesEnabled && this.automaticTitleCancellationId !== undefined,
    setEnabled: async (enabled: boolean) => {
      if (enabled === this.autoTitlesEnabled) {
        if (!enabled) await this.cancelAutomaticTitleRequests();
        return;
      }
      if (!this.storage) throw new Error('Chat settings could not be saved on this device.');
      if (enabled) await this.cancelAutomaticTitleRequests();
      const cancellationId = this.automaticTitleCancellationId;
      this.storage.setItem(CHAT_TITLE_SETTINGS_KEY, !enabled && cancellationId
        ? JSON.stringify({ enabled: false, cancellationId }) : String(enabled));
      this.autoTitlesEnabled = enabled;
      const cancellation = enabled ? undefined : this.cancelAutomaticTitleRequests();
      for (const listener of this.titleSettingListeners) listener();
      await cancellation;
    },
    subscribe: (listener: () => void) => {
      this.titleSettingListeners.add(listener);
      return () => { this.titleSettingListeners.delete(listener); };
    },
    rename: async (threadId: string): Promise<string> => {
      await this.start();
      const thread = this.threads.get(threadId);
      if (!thread) throw new Error('This chat is unavailable for title generation.');
      return this.armTitleRegeneration(thread);
    },
  };

  private applyThreadMetadata(thread: ThreadModel, metadata = this.threadMetadata.get(thread.id)) {
    thread.pluginAuthoringPrefixes = this.pluginAuthoringPrefixes;
    thread.pullRequests = readPullRequestLinks(metadata.pullRequests);
    const worktree = readThreadWorktree(metadata.worktree);
    if (worktree) {
      thread.worktree = worktree;
      thread.cwd ??= worktree.path;
      if (this.folders.has(worktree.projectId)) {
        thread.projectId = worktree.projectId;
        this.homes.set(thread.id, worktree.projectId);
      }
    }
    if (!this.hydratedDurabilityWarnings.has(thread)) {
      this.hydratedDurabilityWarnings.add(thread);
      const savedDurabilityWarning = readDurabilityWarning(metadata.durabilityWarning);
      if (savedDurabilityWarning) {
        thread.restorePersistenceWarning(savedDurabilityWarning, this.now());
        if (savedDurabilityWarning.state === 'unsaved') {
          try { this.threadMetadata.update(thread.id, { durabilityWarning: { ...savedDurabilityWarning, state: 'interrupted' } }); } catch { /* The in-memory notice remains authoritative for this window. */ }
        }
      }
    }
    thread.sideChat ??= this.readSideChat(metadata.sideChat);
    if (thread.sideChat && !thread.savedChatTitleKind && thread.title === SIDE_CHAT_PLACEHOLDER && !this.titles.has(thread.id)) {
      thread.automaticTitlePending = true;
    }
    thread.restorePromptTimes(metadata.promptTimes);
    thread.restoreDismissedQuestions(metadata.dismissedQuestions);
    thread.restoreStopTimes(metadata.stopTimes);
    thread.applyOrganization(metadata);
    this.applyLocalTitle(thread, metadata);
    if (typeof metadata.pinnedAt === 'number' || metadata.pinnedAt === null) thread.pinnedAt = metadata.pinnedAt;
    if (typeof metadata.pinOrderKey === 'string' || metadata.pinOrderKey === null) thread.pinOrderKey = metadata.pinOrderKey;
    if (typeof metadata.archivedAt === 'number' || metadata.archivedAt === null) thread.archivedAt = metadata.archivedAt;
  }

  private localTitleOverride(thread: ThreadModel, { title, titleBaseSeq }: ThreadMetadata): string | undefined {
    if (typeof title !== 'string' || !title.trim()
      || (thread.savedChatTitleKind === 'manual' && (titleBaseSeq === undefined || thread.savedChatTitleSeq > titleBaseSeq))) return;
    return title;
  }

  private applyLocalTitle(thread: ThreadModel, metadata: ThreadMetadata): boolean {
    const title = this.localTitleOverride(thread, metadata);
    if (title === undefined) return false;
    thread.title = title;
    thread.automaticTitlePending = false;
    return true;
  }

  private hasSavedChatTitle(thread: ThreadModel): boolean {
    return thread.savedChatTitleKind === 'manual' || thread.savedChatTitleKind === 'automatic'
      || this.localTitleOverride(thread, this.threadMetadata.get(thread.id)) !== undefined;
  }

  private applyListedTitle(thread: ThreadModel, session: SessionSummary, allowFallback = true): boolean {
    const saved = session.chatTitle;
    if (typeof saved?.title === 'string' && ['pending', 'automatic', 'manual'].includes(saved.kind)) {
      const seq = session.chatTitleSeq;
      if (typeof seq === 'number' && Number.isSafeInteger(seq) && seq >= 0) {
        return this.reconcileSavedChatTitle(thread, saved, seq);
      }
      if (allowFallback && !thread.savedChatTitleKind) this.setSavedChatTitle(thread, saved);
    } else if (session.chatTitleRead !== true) {
      return false;
    } else if (thread.savedChatTitleKind && thread.savedChatTitleSeq < 0) {
      const pendingTitle = thread.pendingTitleBeforeJournal;
      const localTitle = this.titles.get(thread.id);
      thread.savedChatTitleKind = undefined;
      thread.pendingTitleBeforeJournal = undefined;
      thread.title = localTitle ?? pendingTitle ?? (typeof session.title === 'string' ? session.title : '');
      thread.automaticTitlePending = localTitle === undefined
        && (pendingTitle !== undefined || !!thread.sideChat && thread.title === SIDE_CHAT_PLACEHOLDER);
      this.applyLocalTitle(thread, this.threadMetadata.get(thread.id));
      return true;
    } else if (allowFallback && !thread.savedChatTitleKind) {
      const listedTitle = typeof session.title === 'string' ? session.title : '';
      thread.title = this.titles.get(thread.id) ?? (thread.automaticTitlePending ? thread.title : listedTitle || thread.title);
    }
    return false;
  }

  private save() {
    if (this.deferredSessionCache) return false;
    const storage = this.storage;
    if (!storage) {
      this.announceStorageWarning('Atelier cannot save these changes on this device. They are available only for this run and may be lost when the app closes.');
      return false;
    }
    const sessions = [...this.threads.values()].flatMap(thread => {
      // A local empty draft has not reached the engine and must not become a ghost after restart.
      if (thread.loaded && thread.userMessageCount() === 0) return [];
      return [{
        id: thread.id, title: thread.titleText(), projectId: thread.projectId, executor: thread.executor, model: thread.model, mode: thread.mode,
        createdAt: thread.createdAt, updatedAt: thread.updatedAt, archivedAt: thread.archivedAt,
        homeProjectStats: thread.homeProjectStats,
        pluginCreator: thread.pluginCreator,
        ...(thread.automaticTitlePending ? { automaticTitlePending: true } : {}),
        ...(thread.savedChatTitleKind ? { savedChatTitleKind: thread.savedChatTitleKind } : {}),
        ...(thread.pendingTitleBeforeJournal !== undefined ? { pendingTitleBeforeJournal: thread.pendingTitleBeforeJournal } : {}),
      }];
    });
    const value = {
      version: 2, projects: [...this.folders.values()], threads: Object.fromEntries(this.homes),
      ...(this.workspaceRoot !== PLACEHOLDER_ROOT ? { defaultFolder: this.workspaceRoot } : {}),
      defaultMode: this.defaultMode, options: Object.fromEntries(this.levels), sessions,
      providerSelectionExplicit: this.providerSelectionExplicit,
      kimiModelPreferences: Object.fromEntries(this.kimiModelPreferences),
      interactions: Object.fromEntries(this.interactions), titles: Object.fromEntries(this.titles),
      editOperations: Object.fromEntries(this.editOperations),
      homeDispositions: Object.fromEntries(this.homeDispositions), homeObservedAt: Object.fromEntries(this.homeObservedAt),
      trashedChats: [...this.trashedChats.values()],
    };
    try {
      // localStorage operations are synchronous and each browser page runs this
      // read/merge/write to completion before another page can interleave. This
      // makes the persisted snapshot authoritative before callers report success,
      // and lets quota errors reach the visible retry path immediately.
      let latestProjects: unknown = [];
      try { latestProjects = JSON.parse(storage.getItem(STORAGE_KEY) ?? 'null')?.projects; } catch { /* Keep this window's usable snapshot. */ }
      value.projects = mergeProjectSnapshots(latestProjects, value.projects);
      storage.setItem(STORAGE_KEY, JSON.stringify(value));
      this.clearStorageWarning();
      return true;
    } catch { this.announceStorageWarning('Atelier could not save these changes on this device. They are available only for this run and may be lost when the app closes.'); return false; }
  }

  private retryWindowSave() {
    let ids: string[];
    try { ids = this.threadMetadata.retryPending(); }
    catch { return false; }
    for (const id of ids) {
      const thread = this.threads.get(id);
      if (thread) { this.applyThreadMetadata(thread); this.changed(id); }
    }
    const saved = this.save() && this.saveSendAttempts();
    if (saved) this.flush();
    return saved;
  }

  private announceStorageWarning(message: string) {
    const target = globalThis as typeof globalThis & { __HOH_STORAGE_WARNING__?: string };
    if (target.__HOH_STORAGE_WARNING__ === message) return;
    target.__HOH_STORAGE_WARNING__ = message;
    try { globalThis.dispatchEvent(new CustomEvent(STORAGE_WARNING_EVENT, { detail: { message } })); } catch { /* diagnostics still reads the in-memory notice */ }
  }

  private clearStorageWarning() {
    const target = globalThis as typeof globalThis & { __HOH_STORAGE_WARNING__?: string };
    delete target.__HOH_STORAGE_WARNING__;
  }

  /** The chat's level: set by the person's pick; an empty list from T3 never wipes it (only an explicit pick does). */
  private setLevel(thread: ThreadModel, options: unknown, explicit = false) {
    const list = Array.isArray(options) ? options.filter((entry: any) => entry && typeof entry.id === 'string') : [];
    if (!list.length && !explicit) return;
    thread.options = list.length ? list as any : undefined;
    if (list.length) this.levels.set(thread.id, list as any); else this.levels.delete(thread.id);
    this.save();
    this.changed(thread.id);
  }

  private preferredKimiModel(threadId: string, executor: HohExecutor) {
    return executor === 'kimi' ? this.kimiModelPreferences.get(threadId) : undefined;
  }

  private updateModelFromBinding(thread: ThreadModel, reported: unknown) {
    const model = this.preferredKimiModel(thread.id, thread.executor)
      ?? (typeof reported === 'string' && reported && reported !== 'unknown' ? reported : undefined)
      ?? (thread.executor === 'kimi' ? thread.latestKimiJournalModel() : undefined);
    if (model) {
      thread.model = model;
      this.catalogPending.delete(thread.id);
    } else if (!thread.hasConfirmedModel) {
      thread.setDisplayModel(this.model(thread.executor));
      if (thread.executor !== 'kimi' && !this.discoveries[thread.executor]) this.catalogPending.add(thread.id);
    }
  }

  private setThreadModel(thread: ThreadModel, model: string, options: unknown, explicit = false) {
    const changed = thread.executor === 'kimi' && model !== thread.model;
    if (thread.executor === 'kimi' && (explicit || changed)) {
      if (this.deletedThreads.has(thread.id)) return;
      this.kimiModelPreferences.set(thread.id, model);
    }
    const modelChanged = thread.model !== model;
    thread.model = model;
    if (modelChanged) this.save();
    this.setLevel(thread, options, explicit || changed);
  }

  private homeOf(threadId: string) {
    const projectId = this.homes.get(threadId);
    return projectId && this.folders.has(projectId) ? projectId : HOH_PROJECT_ID;
  }

  private folderAt(path: string): FolderProject | undefined {
    const root = folderPath(path);
    for (const folder of this.folders.values()) if (folder.workspaceRoot === root) return folder;
    return undefined;
  }

  /** A chat whose history names a project's folder belongs to that project. */
  private placeByFolder(thread: ThreadModel, inferWorkspace = true) {
    if (!thread.cwd || thread.worktree) return;
    const folder = this.folderAt(thread.cwd);
    if (folder && thread.projectId !== folder.id) {
      thread.projectId = folder.id;
      this.homes.set(thread.id, folder.id);
      this.save();
      this.changed(thread.id);
    } else if (inferWorkspace && !folder && thread.projectId === HOH_PROJECT_ID && !this.workspaceKnown) {
      this.setWorkspaceRoot(thread.cwd);
    }
  }

  // A shell update can flush between pages. The last run on a partial page may
  // be much older than the one the user marked done, even if it looks finished.
  private readingHomeHistory(thread: ThreadModel): boolean {
    return !thread.loaded && this.journals.get(thread)?.ready === false;
  }

  /**
   * The home screen's window into the host (HOH-41 В2; not T3's wire): what the chats are doing, who waits for the person,
   * and the actions of that card. Read with `useSyncExternalStore`: `version` changes with every change of any chat.
   */
  private homeEntry(thread: ThreadModel): HomeEntry | null {
    const withParent = (value: HomeEntry | null): HomeEntry | null => thread.sideChat && value
      ? { ...value, parentTitle: this.threads.get(thread.sideChat.parentSessionId)?.titleText() ?? 'Parent chat' }
      : value;
    const disposition = this.homeDispositions.get(thread.id);
    const projected = thread.home();
    // Live questions and approvals remain actionable even before replay finishes.
    const latest = projected?.request || !this.readingHomeHistory(thread) ? projected : null;
    const entry = latest && disposition && latest.turnOrdinal !== disposition.turnOrdinal && this.failedHomePrompts.has(thread.id)
      ? thread.home(disposition.turnOrdinal)
      : latest;
    // Cold start must not wait for history, but a persisted human decision must remain actionable
    // while that authoritative history is still being replayed. The stable turn ordinal lets replay
    // replace this metadata-only card without caching a second copy of the conversation projection.
    if (!entry && disposition && !thread.loaded) {
      return withParent({
        id: thread.id, title: thread.shell().title, projectId: thread.projectId, providerInstanceId: instanceOf(thread.executor),
        ...(thread.pluginCreator ? { pluginCreator: true } : {}),
        state: disposition.state, turnOrdinal: disposition.turnOrdinal,
        startedAt: thread.updatedAt, doneAt: disposition.markedAt ?? thread.updatedAt,
        steps: { done: 0, total: 0 }, agents: [],
        ...(disposition.state === 'waiting' ? { canComplete: true } : {}),
        ...(disposition.interrupted === true ? { interrupted: true } : {}),
        ...(disposition.stopped === true ? { stopped: true } : {}),
      });
    }
    const interrupted = entry?.interrupted === true || (disposition?.turnOrdinal === entry?.turnOrdinal && disposition?.interrupted === true);
    const stopped = entry?.stopped === true
      || (thread.executor !== 'kimi' && disposition?.turnOrdinal === entry?.turnOrdinal && disposition?.stopped === true);
    const completable = entry?.state === 'done' || (entry?.state === 'ended' && (interrupted || stopped));
    if (!entry || !completable) return withParent(entry);
    return withParent(disposition?.turnOrdinal === entry.turnOrdinal && disposition.state === 'done'
      ? { ...entry, state: 'done', doneAt: disposition.markedAt ?? entry.doneAt, ...(interrupted ? { interrupted: true } : {}), ...(stopped ? { stopped: true } : {}) }
      : { ...entry, state: 'waiting', canComplete: true, ...(interrupted ? { interrupted: true } : {}), ...(stopped ? { stopped: true } : {}) });
  }

  /** Follow the latest turn without changing T3's completed run: only Home waits for human sign-off. */
  private syncHomeDisposition(thread: ThreadModel): boolean {
    if (this.readingHomeHistory(thread)) return false;
    const entry = thread.home();
    if (!entry) return false;
    const current = this.homeDispositions.get(thread.id);
    const interrupted = entry.interrupted === true || (current?.turnOrdinal === entry.turnOrdinal && current.interrupted === true);
    const stopped = entry.stopped === true
      || (thread.executor !== 'kimi' && current?.turnOrdinal === entry.turnOrdinal && current.stopped === true);
    const completable = entry.state === 'done' || (entry.state === 'ended' && (interrupted || stopped));
    if (current?.turnOrdinal === entry.turnOrdinal && current.interrupted === true) {
      // The same turn really resumed: it is no longer a crash placeholder. If it already completed before
      // this flush, keep the person's waiting/done choice but drop the stale interruption label.
      if (entry.state === 'working' || entry.state === 'waiting') {
        this.homeDispositions.delete(thread.id);
        return true;
      }
      if (entry.state === 'done') {
        const { interrupted: _, ...resolved } = current;
        this.homeDispositions.set(thread.id, resolved);
        return true;
      }
    }
    if (current && current.turnOrdinal !== entry.turnOrdinal) {
      if (current.stopped && thread.isKimiPromptQueued(entry.turnOrdinal)) return false;
      if (this.homePrompts.has(thread.id) || (this.failedHomePrompts.has(thread.id) && entry.state === 'ended')) return false;
      this.homeDispositions.delete(thread.id);
      this.failedHomePrompts.delete(thread.id);
      if (!completable) return true;
    }
    const matched = this.homeDispositions.get(thread.id);
    if (completable && (!matched || matched.turnOrdinal !== entry.turnOrdinal)) {
      this.homeDispositions.set(thread.id, {
        turnOrdinal: entry.turnOrdinal, state: 'waiting',
        ...(interrupted ? { interrupted: true } : {}), ...(stopped ? { stopped: true } : {}),
      });
      return true;
    }
    return false;
  }

  private openingAssistant?: Promise<ThreadModel>;

  private async assistantThread(signal: AbortSignal): Promise<ThreadModel> {
    await this.start();
    if (!this.sessionsKnown) await this.loadSessions();
    signal.throwIfAborted();
    if (!this.sessionsKnown || !this.voiceListener || this.engineReconnecting || this.stopped)
      throw new Error('Voice assistant unavailable');
    const saved = [...this.threads.values()].filter(thread => assistantId(thread.id) &&
      thread.archivedAt === null && !this.deletedThreads.has(thread.id) && !this.deletingThreads.has(thread.id))
      .sort((a, b) => b.createdAt - a.createdAt)[0];
    if (saved) {
      const loaded = await this.loaded(saved.id);
      if (!loaded || loaded !== saved || loaded.executor !== 'codex' || loaded.sideChat || loaded.pluginCreator)
        throw new Error('Cannot resume assistant');
      return loaded;
    }
    // Never use a matching user-chosen title as a routing key.
    const id = 'voice-assistant-' + crypto.randomUUID();
    return this.createThread(id, 'Джарвис', assistantModel, undefined, HOH_PROJECT_ID, CODEX_INSTANCE_ID, 'default', false);
  }

  private voiceListener?: (entry: HomeEntry, reply: string | null) => void;
  voiceBrief = '';

  private announceVoice(thread: ThreadModel) {
    if (!this.voiceListener) return;
    const entry = this.home.entry(thread.id);
    if (entry && !entry.pluginCreator && !isSecretaryThreadId(entry.id)) {
      this.voiceListener(entry, thread.lastCompletedAssistantReply());
    }
  }

  readonly home = {
    listenVoice: (listener: (entry: HomeEntry, reply: string | null) => void) => {
      this.voiceListener = listener;
      return () => { if (this.voiceListener === listener) this.voiceListener = undefined; };
    },
    voiceAssistant: async (signal: AbortSignal): Promise<HomeEntry> => {
      const pending = this.openingAssistant ??= this.assistantThread(signal);
      try {
        const thread = await pending;
        signal.throwIfAborted();
        if (!this.voiceListener || !this.sessionVisible(thread.id) || thread.archivedAt !== null)
          throw new Error('Assistant no longer available');
        return this.homeEntry(thread) ?? assistantDraft(thread.id, thread.titleText(), thread.projectId);
      } finally {
        if (this.openingAssistant === pending) this.openingAssistant = undefined;
      }
    },
    voiceHistory: async (id: string, signal: AbortSignal) => {
      const thread = await this.loaded(id);
      signal.throwIfAborted();
      if (!this.voiceListener || !thread || !this.home.entry(id) || thread.pluginCreator ||
          isSecretaryThreadId(id) || assistantId(id) || thread.sideChat) return null;
      return thread.voiceHistory();
    },
    voiceStop: async (id: string) => {
      const thread = this.threads.get(id);
      if (thread && assistantId(id) && thread.executor === 'codex') await this.cancel(thread, undefined, true);
    },
    voiceSteer: async (target: HomeEntry, text: string, signal: AbortSignal, grant: string) => {
      const thread = this.threads.get(target.id);
      if (!this.voiceListener || !assistantId(target.id) || !thread || thread.executor !== 'codex' ||
          this.home.entry(target.id)?.turnOrdinal !== target.turnOrdinal || target.request) return false;
      const targetMessageId = thread.activeNativeSteeringTarget();
      if (!targetMessageId) return false;
      const messageId = crypto.randomUUID();
      signal.throwIfAborted();
      await this.send(thread, this.stopGeneration, messageId, text, [], undefined, undefined, undefined, undefined, false, signal, grant);
      signal.throwIfAborted();
      if (thread.activeNativeSteeringTarget() !== targetMessageId) return false;
      const result = await this.engine.request('session/queue/steer', {
        commandId: crypto.randomUUID(), sessionId: target.id, messageId, targetMessageId,
      });
      return result?.steered === true;
    },
    voiceMessage: async (target: HomeEntry, text: string, signal: AbortSignal, grant?: string) => {
      const generation = this.stopGeneration;
      const thread = await this.loaded(target.id);
      signal.throwIfAborted();
      const entry = this.home.entry(target.id) ?? (thread && assistantId(thread.id) && thread.executor === 'codex' &&
        thread.archivedAt === null && !thread.hasAcceptedPrompt() && !thread.sideChat && !thread.pluginCreator
        ? assistantDraft(thread.id, thread.titleText(), thread.projectId) : null);
      if (!this.voiceListener || !thread || !entry || entry.turnOrdinal !== target.turnOrdinal ||
          entry.request?.id !== target.request?.id || entry.pluginCreator || isSecretaryThreadId(entry.id)) return false;
      if (grant && (thread.executor !== 'codex' || entry.request || entry.state === 'working')) return false;
      if (entry.request) {
        const question = this.questions.get(entry.request.id);
        if (entry.request.kind !== 'question' || question?.sessionId !== target.id ||
            question.questions.length !== 1 || question.questions[0].intent) return false;
        await this.respondImmediately(target.id, { requestId: entry.request.id, answers: { [question.questions[0].id]: text } });
        this.flush();
      } else {
        await this.send(thread, generation, crypto.randomUUID(), text, [], undefined, undefined, undefined, undefined, false, signal, grant);
      }
      return true;
    },
    version: () => this.homeVersion,
    canAttachToQuestion: (threadId: string, requestId: string) => {
      const question = this.questions.get(requestId);
      return question?.sessionId === threadId && this.questionsWithAttachments.has(question);
    },
    subscribe: (listener: () => void) => { this.homeListeners.add(listener); return () => { this.homeListeners.delete(listener); }; },
    entry: (threadId: string): HomeEntry | null => {
      const thread = this.threads.get(threadId);
      if (!thread || !this.sessionVisible(threadId) || thread.archivedAt !== null) return null;
      const entry = this.homeEntry(thread);
      return thread.sideChat && entry?.request === undefined ? null : entry;
    },
    entries: (): HomeEntry[] => [...this.threads.values()].filter(thread => this.sessionVisible(thread.id) && thread.archivedAt === null).map(thread => this.homeEntry(thread)).filter((entry): entry is HomeEntry => entry !== null && (!this.threads.get(entry.id)?.sideChat || entry.request !== undefined)),
    // Grouped Home uses the same visible chats as Recent chats, even before their turns replay.
    projectEntries: (): HomeEntry[] => [...this.threads.values()].flatMap(thread => {
      if (!this.sessionVisible(thread.id)) return [];
      const shell = thread.shell();
      if (thread.archivedAt !== null || (!thread.sideChat && shell.latestUserMessageAt === null)) return [];
      const projected = this.homeEntry(thread);
      if (thread.sideChat && projected?.request === undefined) return [];
      const entry: HomeEntry = projected ?? {
        id: thread.id, title: shell.title, projectId: thread.projectId, providerInstanceId: instanceOf(thread.executor),
        ...(thread.pluginCreator ? { pluginCreator: true } : {}),
        state: 'ended', turnOrdinal: 0, startedAt: thread.updatedAt, doneAt: null,
        steps: { done: 0, total: 0 }, agents: [],
      };
      return [{ ...entry, projectStats: thread.homeProjectStats,
        ...(thread.pinnedAt === null ? {} : { pinnedAt: thread.pinnedAt }) }];
    }),
    // This count is also consumed independently by the project view.
    projectCounts: (): Record<string, number> => {
      const counts: Record<string, number> = {};
      for (const thread of this.threads.values()) if (this.sessionVisible(thread.id) && !thread.sideChat && thread.archivedAt === null) counts[thread.projectId] = (counts[thread.projectId] ?? 0) + 1;
      return counts;
    },
    projectTitle: (projectId: string) => this.folders.get(projectId)?.title ?? NO_PROJECT_TITLE,
    /** Stable private color key for Home folders: a title can change, the workspace path does not. */
    projectKey: (projectId: string) => projectId === HOH_PROJECT_ID ? this.workspaceRoot : this.folders.get(projectId)?.workspaceRoot ?? projectId,
    pullRequestRepository: async (threadId: string) => {
      await this.start();
      const thread = this.threads.get(threadId);
      return thread ? pullRequestRepository(await this.pullRequestRemotes(thread)) : null;
    },
    /** Retry persistence of the current in-memory window state after a quota or availability failure. */
    retrySave: () => this.retryWindowSave(),
    refreshImportedSessions: async (ids: readonly string[]) => {
      await this.start();
      return await this.readSessions() && ids.every(id => this.threads.has(id));
    },
    pendingSendAttempts: (threadId: string) => [...this.sendAttempts.values()]
      .filter(attempt => attempt.threadId === threadId && attempt.visible)
      .map(({ messageId, text, request, pending, failureCode }) => ({
        messageId, text, canRetry: !!request, pending,
        ...(failureCode === SESSION_WRITE_LEASE_UNAVAILABLE ? { failureCode } : {}),
      })),
    retrySend: (threadId: string, messageId: string) => this.retrySend(threadId, messageId),
    canCancelQueuedMessage: (threadId: string, runId: string) =>
      !this.engineReconnecting && this.threads.get(threadId)?.queuedNativeMessageId(runId) !== undefined,
    canStartQueuedMessage: (threadId: string, runId: string) => {
      const thread = this.threads.get(threadId);
      return !this.engineReconnecting && !this.deletingThreads.has(threadId) && thread?.archivedAt === null
        && !thread.engineRunning && thread.activeRunId() === null && thread.queuedNativeMessageId(runId) !== undefined;
    },
    canSteerQueuedMessage: (threadId: string, runId: string, targetRunId: string) => {
      const thread = this.threads.get(threadId);
      return !this.engineReconnecting && !this.deletingThreads.has(threadId) && thread?.archivedAt === null
        && thread.queuedSteeringTarget(runId, targetRunId) !== undefined;
    },
    canEditQueuedMessage: (threadId: string, runId: string) => {
      const thread = this.threads.get(threadId);
      return !this.engineReconnecting && !this.deletingThreads.has(threadId) && thread?.archivedAt === null
        && thread.queuedMessage(runId) !== undefined;
    },
    canForceStopFromRun: (threadId: string, runId: string) =>
      !this.engineReconnecting && !this.deletingThreads.has(threadId)
      && this.threads.get(threadId)?.forceStopMessageId(runId) !== undefined,
    canForkFromRun: (threadId: string, runId: string) => {
      const thread = this.threads.get(threadId);
      return !this.engineReconnecting && thread?.bindingKnown === true && !thread.builtin && !thread.sideChat && thread.archivedAt === null
        && !this.deletingThreads.has(threadId) && thread.completedRunEndSeq(runId) !== undefined;
    },
    delegationParentPoint: (threadId: string) => {
      const thread = this.threads.get(threadId);
      if (!thread?.bindingKnown || !thread.cwd || thread.builtin || thread.sideChat || thread.archivedAt !== null
        || this.engineReconnecting || this.deletingThreads.has(threadId)) return undefined;
      const point = thread.delegationPoint();
      const gitProject = this.delegationWorktreeProject(thread);
      return point ? { runId: point.runId, nodeId: point.nodeId, cwd: thread.cwd,
        ...(gitProject ? { gitProjectRoot: gitProject.workspaceRoot } : {}) } : undefined;
    },
    canStopManagedChild: (parentId: string, childId: string, runId: string) => {
      if (this.stopped || this.engineReconnecting || typeof runId !== 'string' || !runId
        || this.deletingThreads.has(parentId) || this.deletingThreads.has(childId)) return false;
      const parent = this.threads.get(parentId);
      const child = this.threads.get(childId);
      return parent?.archivedAt === null && child?.archivedAt === null && child.bindingKnown
        && !child.builtin && child.delegation?.parentSessionId === parentId
        && child.activeRunId() === runId && !child.hasPendingStopRequest();
    },
    stopManagedChild: async (parentId: string, childId: string, runId: string) => {
      if (!this.home.canStopManagedChild(parentId, childId, runId)) {
        throw new Error('This delegated turn is no longer available to stop.');
      }
      // The child's own Stop binds its active run to the engine message and cancellation fence.
      await this.dispatch({ type: 'run.interrupt', commandId: `stop-managed-child-${childId}-${runId}`,
        threadId: childId, runId, holdQueue: true });
    },
    mergeBackParentId: (threadId: string) => this.threads.get(threadId)?.mergeBackParentId(),
    canMergeBack: (sourceId: string, targetId: string, runId: string) => {
      const source = this.threads.get(sourceId);
      const target = this.threads.get(targetId);
      if (this.engineReconnecting || !source || !target || source.builtin || target.builtin
        || source.archivedAt !== null || target.archivedAt !== null
        || this.deletingThreads.has(sourceId) || this.deletingThreads.has(targetId)
        || source.mergeBackParentId() !== targetId
        || source.completedOwnRunEndSeq(runId) === undefined
        || target.engineRunning || target.running || target.activeRunId()
        || target.queuedMessageIds().length > 0) return false;
      const pending = target.pendingMergeBackSource();
      return pending === undefined || pending === sourceId;
    },
    restartAgentSession: async (threadId: string) => {
      await this.start();
      if (!this.threads.has(threadId) || this.deletingThreads.has(threadId)) {
        throw new Error('This chat is no longer available.');
      }
      await this.engine.request('hoh/executor/session/restart', { sessionId: threadId });
    },
    readSkillInstructions: async (route: string): Promise<string> => {
      const request = skillPreviewRequest(route);
      if (!request) throw new Error('The provider did not report an instruction file for this skill.');
      try {
        const result = await this.engine.request('hoh/executor/skill/read', request);
        if (typeof result?.contents === 'string') return result.contents;
      } catch (error) {
        throw new Error(englishError(error, 'The skill instructions are unavailable.').slice(0, 512));
      }
      throw new Error('The skill instructions are unavailable.');
    },
    /** A portable, content-only snapshot assembled from every journal page, independent of T3's bounded view. */
    exportConversation: async (threadId: string) => {
      if (typeof threadId !== 'string' || !threadId || threadId.length > 256) throw new Error('Choose a valid chat to export.');
      const thread = await this.loaded(threadId, false, true);
      if (!thread || this.threads.get(threadId) !== thread) throw new Error('This chat is no longer available. Refresh and try again.');
      if (!this.journalFor(thread).ready) throw new Error('The saved conversation history is unavailable. Reopen this chat and retry the export.');
      const messages = [...thread.searchableMessages()].reverse().map(({ role, text, createdAt }) => ({
        role, text, createdAt: new Date(createdAt).toISOString(),
      }));
      return {
        format: 'alexandrie-atelier-chat-history',
        version: 1,
        title: thread.titleText(),
        updatedAt: new Date(thread.updatedAt).toISOString(),
        note: 'Review the conversation text before sharing. The export excludes tool output, settings, attachments and local files.',
        messages,
      };
    },
    trashEntries: () => [...this.trashedChats.values()].filter(entry => entry.entryId),
    restoreTrashEntry: (entryId: string) => this.restoreTrashEntry(entryId),
    quarantineChat: (threadId: string, title: string) => this.quarantineChat(threadId, title),
    isDamagedChat: (threadId: string) => this.isDamagedChat(threadId),
    /** Approve or decline a waiting permission request, as the chat's buttons do. */
    answer: async (threadId: string, requestId: string, decision: 'accept' | 'decline') => {
      await this.respondImmediately(threadId, { requestId, decision });
      this.flush();
    },
    continue: async (threadId: string, turnOrdinal: number, messageId: string) => {
      if (this.continuingHomeThreads.has(threadId)) return false;
      const stopGeneration = this.stopGeneration;
      this.continuingHomeThreads.add(threadId);
      try {
        const thread = await this.loaded(threadId);
        const entry = this.home.entry(threadId);
        if (!thread || entry?.state !== 'waiting' || !entry.canComplete || entry.request ||
            entry.turnOrdinal !== turnOrdinal || thread.activeRunId() !== null || thread.queuedMessageIds().length > 0) return false;
        await this.send(thread, stopGeneration, messageId, 'continue');
        return true;
      } finally {
        this.continuingHomeThreads.delete(threadId);
        this.flush();
      }
    },
    /** A completed answer becomes Done only by the person's explicit action on that exact turn. */
    complete: async (threadId: string, turnOrdinal?: number) => {
      const thread = await this.loaded(threadId, false, true);
      const disposition = this.homeDispositions.get(threadId);
      const latest = thread?.home();
      const entry = latest && disposition && latest.turnOrdinal !== disposition.turnOrdinal && this.failedHomePrompts.has(threadId)
        ? thread?.home(disposition.turnOrdinal)
        : latest;
      const interrupted = entry?.interrupted === true || (disposition?.turnOrdinal === entry?.turnOrdinal && disposition?.interrupted === true);
      const stopped = disposition?.turnOrdinal === entry?.turnOrdinal && disposition?.stopped === true;
      if (!thread || !entry || (entry.state !== 'done' && !(entry.state === 'ended' && (interrupted || stopped)))) return false;
      if (turnOrdinal !== undefined && entry.turnOrdinal !== turnOrdinal) return false;
      if (disposition?.turnOrdinal === entry.turnOrdinal && disposition.state === 'done') return true;
      this.homeDispositions.set(threadId, {
        turnOrdinal: entry.turnOrdinal, state: 'done', markedAt: this.now(),
        ...(interrupted ? { interrupted: true } : {}), ...(stopped ? { stopped: true } : {}),
      });
      this.save();
      this.changed(threadId);
      this.flush();
      return true;
    },
    /** A new chat with this first message, in the project (or "No project"); returns its id. */
    start: async (message: string, projectId?: string, signal?: AbortSignal) => {
      await this.start();
      signal?.throwIfAborted();
      const threadId = 'thread-' + (globalThis.crypto?.randomUUID?.() ?? this.now().toString(36));
      await this.launch({ threadId, commandId: 'home-' + threadId, projectId: projectId ?? HOH_PROJECT_ID, initialMessage: { messageId: 'msg-' + threadId, text: message, attachments: [] } }, signal);
      return threadId;
    },
  };

  readonly sessionImport = {
    scan: async (source: SessionImportSource): Promise<SessionImportScanResult> => {
      try {
        return await this.engine.request('session/import/scan', { source });
      } catch (error) {
        throw new Error(englishError(error, 'Could not read the session history.'));
      }
    },
    save: async (source: SessionImportSource, fingerprint: string, executor: HohExecutor, projectId: string) => {
      await this.start();
      if (!isHohExecutor(executor)) throw new Error('Choose a harness.');
      const folder = projectId === HOH_PROJECT_ID ? null : this.folders.get(projectId);
      if (folder === undefined || folder?.archivedAt != null) throw new Error('Choose an active project.');
      // The importer binds this session directly. It never changes the default executor or access mode.
      const model = this.model(executor);
      const { session, created }: SessionImportResult = await this.engine.request('session/import', {
        source, fingerprint, executor, model,
      });
      const { id, title, createdAt, updatedAt } = session;
      if (!id || this.deletedThreads.has(id) || this.deletingThreads.has(id)) throw new Error('Could not open the imported session.');
      // Publish a shell immediately. Normal session/resume and paginated replay supply the history.
      let thread = this.threads.get(id);
      if (!thread) {
        thread = new ThreadModel({ id, title, automaticTitle: false, createdAt: createdAt ?? updatedAt, updatedAt,
          executor, model, mode: 'confirm', bindingKnown: false, projectId: this.homeOf(id) });
        this.applyListedTitle(thread, session);
        this.applyThreadMetadata(thread);
        this.threads.set(id, thread);
      }
      let warning: string | undefined;
      if (!created && thread.projectId !== projectId) {
        warning = 'Already imported in ' + this.home.projectTitle(thread.projectId) + '.';
      }
      if (created && folder) {
        try {
          await this.ensureSessionResumed(id, true);
          if (this.folders.get(projectId) !== folder || folder.archivedAt != null) throw new Error('The project changed.');
          await this.selectLaunchProject(thread, folder);
        } catch (error) {
          warning = 'Imported to ' + NO_PROJECT_TITLE + '. ' + englishError(error, 'Could not set the project folder.');
        }
      }
      if (thread.projectId === HOH_PROJECT_ID) this.showProject();
      this.save();
      this.changed(id);
      this.flush();
      this.schedulePeekToday();
      return { id, created, warning };
    },
  };

  private readonly pluginCreatorListeners = new Set<() => void>();

  private pluginCreatorChanged() {
    for (const listener of this.pluginCreatorListeners) listener();
  }

  /** This API is called by the trusted Workspace shell after native package validation. */
  readonly secretaryChat: SecretaryChatApi = {
    hasThread: async threadId => {
      if (!isSecretaryThreadId(threadId)) return false;
      await this.start();
      return this.threads.get(threadId)?.archivedAt === null
        && !this.deletingThreads.has(threadId) && !this.deletedThreads.has(threadId);
    },
    bind: (threadId, input) => {
      if (!isSecretaryThreadId(threadId)) throw new Error('Некорректный чат секретаря.');
      this.secretaryContexts.set(threadId, { revision: input.revision, prefix: secretaryPromptPrefix(input) });
    },
    getProposal: async threadId => {
      const context = this.secretaryContexts.get(threadId);
      if (!context) return null;
      await this.start();
      const thread = await this.loaded(threadId, false, true);
      if (!thread || thread.archivedAt !== null || this.deletingThreads.has(threadId)
        || this.threads.get(threadId) !== thread || this.secretaryContexts.get(threadId) !== context) return null;
      const answer = thread.lastCompletedAssistantReply();
      return answer === null ? null : readSecretaryProposal(answer, context.revision);
    },
  };

  private pluginCreatorHarnesses(): PluginCreatorOptions['harnesses'] {
    return (['claude', 'codex'] as const).map(executor => {
      const provider = this.provider(executor);
      const model = this.model(executor);
      return {
        executor, name: provider.displayName, model,
        available: provider.availability === 'available' && !!model,
        reason: provider.message ?? undefined,
      };
    });
  }

  pluginCreator(skill: string, guide?: string): PluginCreatorApi {
    const prefixes = pluginAuthoringPrefixes(skill, guide);
    const [promptPrefix] = prefixes;
    this.pluginAuthoringPrefixes = prefixes;
    for (const thread of this.threads.values()) thread.pluginAuthoringPrefixes = this.pluginAuthoringPrefixes;
    return {
      options: async () => {
        await this.start();
        return {
          projects: [...this.folders.values()]
            .filter(folder => folder.archivedAt === null)
            .map(({ id, title, workspaceRoot }) => ({ id, title, path: workspaceRoot })),
          harnesses: this.pluginCreatorHarnesses(),
        };
      },
      subscribe: listener => {
        this.pluginCreatorListeners.add(listener);
        return () => this.pluginCreatorListeners.delete(listener);
      },
      launch: async ({ projectId, executor, brief }) => {
        const task = typeof brief === 'string' ? brief.trim() : '';
        if (!task || task.length > MAX_PLUGIN_BRIEF) throw new Error('Enter a plugin description of up to 8,000 characters.');
        if (executor !== 'claude' && executor !== 'codex') throw new Error('Choose a harness.');
        await this.start();
        const project = this.folders.get(projectId);
        if (!project || project.archivedAt !== null) throw new Error('Choose a folder for the plugin.');
        const provider = this.pluginCreatorHarnesses().find(harness => harness.executor === executor);
        if (!provider?.available) throw new Error(provider?.reason ?? 'The selected harness is unavailable.');
        const threadId = 'thread-' + (globalThis.crypto?.randomUUID?.() ?? `${this.now().toString(36)}-${Math.random().toString(36).slice(2)}`);
        const result = await this.launch({
          threadId, commandId: 'plugin-creator-' + threadId, projectId,
          title: 'Plugin Creator',
          modelSelection: { instanceId: instanceOf(executor), model: provider.model },
          initialMessage: { messageId: 'msg-' + threadId, text: promptPrefix + task, attachments: [] },
        });
        return result.threadId;
      },
    };
  }

  private iso() { return new Date(this.now()).toISOString(); }
  private normalizeCodexSelection() {
    const discovery = this.discoveries.codex;
    const selected = this.selectedModel;
    if (this.selectedExecutor !== 'codex' || !selected || !discovery || discovery.versionStatus === 'unsupported'
      || discovery.detail || discovery.modelsComplete === false || !discovery.models.length || listedCodexModel(discovery, selected)) return;
    const available = defaultCodexModel(discovery);
    void this.withSelectionMutation(async () => {
      if (this.stopped || this.discoveries.codex !== discovery || this.selectedExecutor !== 'codex'
        || this.selectedModel !== selected) return;
      await this.applyModelLocked('codex', available);
    }).catch(() => undefined);
  }
  private model(executor: HohExecutor = this.selectedExecutor) {
    if (isFullAccessExecutor(executor)) return fullAccessModel(executor, this.discoveries[executor], this.selectedModel);
    if (executor === 'codex' && this.selectedExecutor === 'codex' && this.discoveries.codex?.modelsComplete === false && this.selectedModel) {
      return this.selectedModel;
    }
    return executor === 'codex'
      ? listedCodexModel(this.discoveries.codex, this.selectedModel) ?? defaultCodexModel(this.discoveries.codex)
      : listedClaudeModel(this.discoveries.claude, this.selectedModel) ?? defaultClaudeModel(this.discoveries.claude);
  }

  /** Listen to the engine and read what it already has. Safe to call more than once. */
  start(): Promise<void> {
    if (this.stopped) return Promise.reject(new Error('HoH host has stopped.'));
    if (this.started) return this.started;
    let attempt: Promise<void>;
    attempt = this.load().catch(error => {
      // The window's first streams share one startup attempt. Recover a transient
      // registration error once before reporting failure to all waiting streams.
      this.releaseEngineSubscriptions();
      if (this.stopped) throw error;
      return this.load();
    }).catch(error => {
      this.releaseEngineSubscriptions();
      if (this.started === attempt) this.started = undefined;
      throw error;
    });
    this.started = attempt;
    return attempt;
  }

  private releaseEngineSubscriptions() {
    for (const off of this.unsubscribers.splice(0).reverse()) {
      try { off(); } catch { /* Continue releasing the remaining listeners. */ }
    }
  }

  private async registerEngineSubscription(register: () => Promise<(() => void) | void> | (() => void) | void) {
    if (this.stopped) throw new Error('HoH host has stopped.');
    const off = await register();
    if (typeof off !== 'function') throw new Error('The engine did not return an unsubscribe function.');
    if (this.stopped) {
      try { off(); } finally { throw new Error('HoH host has stopped.'); }
    }
    this.unsubscribers.push(off);
  }

  stop() {
    this.stopped = true;
    this.promptSuggestionWatches.clear();
    for (const timer of this.stopRequestTimers.values()) clearTimeout(timer);
    this.stopRequestTimers.clear();
    void this.cancelAutomaticTitleRequests().catch(() => {});
    for (const id of this.titleRequests.keys()) this.discardTitleRequest(id);
    this.git.stop();
    this.terminals?.stop();
    this.releaseEngineSubscriptions();
    this.cancelDurabilityChecks();
    if (this.flushTimer) clearTimeout(this.flushTimer);
    for (const url of this.previewUrls.values()) URL.revokeObjectURL(url);
    this.previewUrls.clear();
    for (const id of this.filePreviews.keys()) this.dropFilePreview(id);
    this.fileReferences.clear();
    this.uploads.clear();
    this.slots.clear();
    for (const { url } of this.projectIconUrls.values()) URL.revokeObjectURL(url);
    this.projectIconUrls.clear();
    for (const image of this.localImageUrls.values()) URL.revokeObjectURL(image.url);
    this.localImageUrls.clear();
    this.localImageFailures.clear();
    this.localImageInflight.clear();
    this.localImageAttempts.clear();
    this.localImageGlobalAttempts = [];
    this.localImageReservations.clear();
    this.wakeLocalImageReaders();
    this.localImageBytes = 0;
    for (const waiters of this.localImageContextWaiters.values()) {
      for (const waiter of waiters) {
        if (waiter.graceTimer) clearTimeout(waiter.graceTimer);
        waiter.resolve(undefined);
      }
    }
    this.localImageContextWaiters.clear();
    this.localImageContextInflight.clear();
    this.failedLocalImageContexts.clear();
    this.creatingThreads.clear();
    this.sentPreviewIds.clear();
  }

  /** A CSP-local address for bytes already checked by the attachment intake. */
  private previewUrl(image: KeptImage): string {
    const existing = this.previewUrls.get(image.id);
    if (existing) return existing;
    const url = URL.createObjectURL(new Blob([bytesOfBase64(image.data)], { type: image.mimeType }));
    this.previewUrls.set(image.id, url);
    return url;
  }

  private dropFilePreview(id: string) {
    const preview = this.filePreviews.get(id);
    if (!preview) return;
    URL.revokeObjectURL(preview.url);
    this.filePreviews.delete(id);
    this.filePreviewBytes -= preview.size;
  }

  private cacheFilePreview(id: string, blob: Blob, mimeType: string) {
    const activeDocument = /^(?:text\/html|application\/xhtml\+xml)(?:;|$)/i.test(mimeType);
    const type = activeDocument ? 'application/octet-stream' : mimeType;
    const url = URL.createObjectURL(blob.slice(0, blob.size, type));
    while (this.filePreviews.size >= MAX_ATTACHMENTS || this.filePreviewBytes + blob.size > MAX_TOTAL_FILE_BYTES) {
      this.dropFilePreview(this.filePreviews.keys().next().value!);
    }
    this.filePreviews.set(id, { url, size: blob.size });
    this.filePreviewBytes += blob.size;
    return url;
  }

  private async filePreview(id: string, upload: KeptAttachment | undefined) {
    const existing = this.filePreviews.get(id);
    if (existing) {
      this.filePreviews.delete(id);
      this.filePreviews.set(id, existing);
      return existing.url;
    }
    if (upload?.type === 'file') return this.cacheFilePreview(id, upload.blob, upload.mimeType);
    const stored = this.fileReferences.get(id);
    if (!stored) return undefined;
    const pending = this.filePreviewReads.get(id);
    if (pending) return pending;
    const read = this.readFilePreview(stored.reference).then(blob => {
      if (this.stopped) throw new Error('The chat window is closed.');
      return this.cacheFilePreview(id, blob, stored.file.mimeType);
    }).finally(() => this.filePreviewReads.delete(id));
    this.filePreviewReads.set(id, read);
    return read;
  }

  private async readFilePreview(attachment: FileAttachmentReference) {
    const chunks: Uint8Array<ArrayBuffer>[] = [];
    for (let offset = 0; offset < attachment.bytes; offset += FILE_CHUNK_BYTES) {
      if (this.stopped) throw new Error('The chat window is closed.');
      const result = await this.engine.request('session/attachment/read', { attachment, offset });
      const chunk = bytesOfBase64(result.data);
      if (chunk.length !== Math.min(FILE_CHUNK_BYTES, attachment.bytes - offset)) throw new Error('The file attachment is incomplete.');
      chunks.push(chunk);
    }
    return new Blob(chunks);
  }

  private applyThreadEvent(thread: ThreadModel, event: any, acceptTitle: boolean, live = false) {
    this.clearCancelledSendAttempts(thread.id, event);
    if (event?.type === 'plugin:external-harness/queued-user-steer' && event.data?.sessionId === thread.id
      && (event.data.status === 'applied' || event.data.status === 'unconfirmed')
      && this.sendAttempts.get(event.data.messageId)?.threadId === thread.id) this.forgetSendAttempt(event.data.messageId);
    const queued = event && journalQueuedPrompt(thread.id, event);
    if (queued || (event?.type === 'user/message' && event.data?.source?.kind === 'user')) {
      for (const entry of journalFiles(queued?.message.content ?? event.data.content)) this.fileReferences.set(entry.file.id, entry);
    } else if (event?.type === 'agent/inbox/spliced' && Array.isArray(event.data?.inserted)) {
      for (const message of event.data.inserted) {
        if (message?.source?.kind !== 'user') continue;
        for (const entry of journalFiles(message.content)) this.fileReferences.set(entry.file.id, entry);
      }
    }
    thread.voiceBrief = this.voiceBrief;
    return thread.applyEvent(event, acceptTitle, live);
  }

  private settleLocalImageContext(threadId: string, thread: ThreadModel | undefined) {
    const waiters = this.localImageContextWaiters.get(threadId);
    if (!waiters) return;
    this.localImageContextWaiters.delete(threadId);
    for (const waiter of waiters) {
      if (waiter.graceTimer) clearTimeout(waiter.graceTimer);
      waiter.resolve(thread);
    }
  }

  /** A real draft lifecycle event promotes an early media lookup beyond its registration grace. */
  private registerLocalImageContext(threadId: string) {
    for (const waiter of this.localImageContextWaiters.get(threadId) ?? []) {
      if (waiter.graceTimer) clearTimeout(waiter.graceTimer);
      waiter.graceTimer = undefined;
    }
  }

  private waitForLocalImageContext(threadId: string, requireTransition = false, allowRegistrationGrace = false): Promise<ThreadModel | undefined> {
    const existing = this.threads.get(threadId);
    if (!requireTransition && existing?.cwd) return Promise.resolve(existing);
    if (this.stopped || this.failedLocalImageContexts.has(threadId)) return Promise.resolve(undefined);
    return new Promise(resolve => {
      let waiters = this.localImageContextWaiters.get(threadId);
      if (!waiters) this.localImageContextWaiters.set(threadId, waiters = new Set());
      const waiter: LocalImageContextWaiter = { resolve };
      if (allowRegistrationGrace && !this.threadSinks.has(threadId) && !this.creatingThreads.has(threadId)) {
        waiter.graceTimer = setTimeout(() => {
          const current = this.localImageContextWaiters.get(threadId);
          if (!current?.delete(waiter)) return;
          if (!current.size) this.localImageContextWaiters.delete(threadId);
          waiter.graceTimer = undefined;
          resolve(undefined);
        }, this.localImageContextGraceMs);
      }
      waiters.add(waiter);
    });
  }

  private async refreshLocalImageContext(threadId: string, waitForTransition: boolean) {
    const thread = this.threads.get(threadId);
    if (!thread || this.stopped) return undefined;
    try {
      await this.loaded(threadId);
      await this.ensureSessionResumed(threadId);
      const cwd = folderPath((await this.engine.request('session/working-directory/get', { sessionId: threadId }))?.cwd);
      if (cwd) {
        thread.cwd = cwd;
        this.placeByFolder(thread);
        this.settleLocalImageContext(threadId, thread);
        return thread;
      }
    } catch { /* a pending draft is completed by createThread or working-directory/change */ }
    return waitForTransition && (this.threadSinks.has(threadId) || this.creatingThreads.has(threadId))
      ? this.waitForLocalImageContext(threadId, true)
      : undefined;
  }

  /** Trust UI shares the host's resume barrier for every request scoped to a saved session. */
  async trustRequest(method: string, params: any) {
    const id = typeof params?.sessionId === 'string' ? params.sessionId : null;
    if (id) {
      await this.start();
      const thread = this.threads.get(id);
      if (!thread) throw new Error('Conversation is not ready yet.');
      await this.loaded(id);
      await this.ensureSessionResumed(id);
    }
    return this.engine.request(method, params);
  }

  /** Resolve an optimistic media-file only after its stable thread id owns an authoritative cwd. */
  private async localImageThreadContext(threadId: string, admittedBeforeRegistration: boolean) {
    await this.start();
    let thread = await this.loaded(threadId);
    if (!thread) {
      if (this.failedLocalImageContexts.has(threadId)) return undefined;
      // The built client can render its optimistic first message before either subscribeThread
      // or thread.create reaches the host. The resource lookup becomes the first draft event,
      // bounded until one of those authoritative lifecycle events registers the same id.
      thread = await this.waitForLocalImageContext(threadId, false, true);
    }
    if (!thread || this.stopped) return undefined;
    const ready = thread.cwd ? thread : await this.refreshLocalImageContext(thread.id, true);
    return ready ? { thread: ready, admittedBeforeRegistration } : undefined;
  }

  private localImageThreadContextForPath(threadId: string, path: string, admittedBeforeRegistration: boolean) {
    const thread = this.threads.get(threadId);
    if (!this.stopped && thread?.loaded && thread.cwd) {
      return Promise.resolve({ thread, admittedBeforeRegistration });
    }
    const requestKey = `${threadId}\0${path}`;
    const existing = this.localImageContextInflight.get(requestKey);
    if (existing) return existing;
    let threadInflight = 0;
    for (const key of this.localImageContextInflight.keys()) {
      if (key.startsWith(`${threadId}\0`)) threadInflight++;
    }
    if (this.localImageContextInflight.size >= LOCAL_IMAGE_MAX_INFLIGHT
      || threadInflight >= LOCAL_IMAGE_THREAD_MAX_INFLIGHT) {
      return Promise.reject(new LocalImageContextCapacityError(
        'Image unavailable: too many project images are waiting for this conversation folder.',
      ));
    }
    const pending = this.localImageThreadContext(threadId, admittedBeforeRegistration).finally(() => {
      if (this.localImageContextInflight.get(requestKey) === pending) this.localImageContextInflight.delete(requestKey);
    });
    this.localImageContextInflight.set(requestKey, pending);
    return pending;
  }

  private tryReserveLocalImage(requestKey: string, threadId: string): boolean {
    let reservedGlobalBytes = 0;
    let reservedGlobalEntries = 0;
    let reservedThreadBytes = 0;
    let reservedThreadEntries = 0;
    let reservedThreadIdentities = 0;
    let threadInflight = 0;
    for (const reservation of this.localImageReservations.values()) {
      reservedGlobalBytes += reservation.reservedBytes;
      if (!reservation.replacing) reservedGlobalEntries++;
      if (reservation.threadId !== threadId) continue;
      threadInflight++;
      reservedThreadBytes += reservation.reservedBytes;
      if (!reservation.replacing) reservedThreadEntries++;
      if (reservation.reservesIdentity) reservedThreadIdentities++;
    }
    let threadBytes = 0;
    let threadEntries = 0;
    let threadIdentities = 0;
    let existing: LocalImageUrl | undefined;
    for (const retained of this.localImageUrls.values()) {
      if (retained.threadId !== threadId) continue;
      threadBytes += retained.sizeBytes;
      threadEntries++;
      threadIdentities += retained.requestKeys.size;
      if (retained.requestKeys.has(requestKey)) existing = retained;
    }
    if (!existing && threadIdentities >= LOCAL_IMAGE_THREAD_MAX_IDENTITIES)
      throw new Error('Image unavailable: too many project image paths are already retained for this conversation.');
    const replacedBytes = existing?.sizeBytes ?? 0;
    // A known retained key is a replacement reservation: it cannot grow retention until the
    // canonical post-read size check succeeds, so refreshing it needs no speculative byte slot.
    const reservedSize = existing?.sizeBytes ?? LOCAL_IMAGE_BYTES;
    const retained = {
      globalBytes: this.localImageBytes, globalEntries: this.localImageUrls.size,
      threadBytes, threadEntries,
      replacedBytes, replacing: !!existing, sizeBytes: reservedSize,
    };
    if (!localImageRetentionFits(retained))
      throw new Error('Image unavailable: too many project images are already open in this window.');
    // Active reads may use less than their reservations, or fail and free their slots.
    if (this.localImageReservations.size >= LOCAL_IMAGE_MAX_INFLIGHT
      || threadInflight >= LOCAL_IMAGE_THREAD_MAX_INFLIGHT
      || (!existing && threadIdentities + reservedThreadIdentities >= LOCAL_IMAGE_THREAD_MAX_IDENTITIES)
      || !localImageRetentionFits({
        ...retained,
        globalBytes: retained.globalBytes + reservedGlobalBytes,
        globalEntries: retained.globalEntries + reservedGlobalEntries,
        threadBytes: threadBytes + reservedThreadBytes,
        threadEntries: threadEntries + reservedThreadEntries,
      })) return false;
    this.localImageReservations.set(requestKey, {
      threadId, reservedBytes: reservedSize - replacedBytes,
      replacing: !!existing, reservesIdentity: !existing,
    });
    return true;
  }

  private wakeLocalImageReaders() {
    for (const resolve of this.localImageReservationWaiters) resolve();
    this.localImageReservationWaiters.clear();
  }

  private async readLocalImageWhenReady(threadId: string, path: string, requestKey: string, cwd: string | null) {
    for (;;) {
      if (this.stopped) throw new Error('Image unavailable: this window has closed.');
      if (this.deletedThreads.has(threadId)) throw new Error('Image unavailable: this conversation has been deleted.');
      if (this.tryReserveLocalImage(requestKey, threadId)) break;
      await new Promise<void>(resolve => this.localImageReservationWaiters.add(resolve));
    }
    try {
      return await this.readLocalImage(threadId, path, requestKey, cwd);
    } finally {
      this.localImageReservations.delete(requestKey);
      this.wakeLocalImageReaders();
    }
  }

  private bindLocalImageRequest(requestKey: string, key: string, cwd: string | null) {
    const retained = this.localImageUrls.get(key);
    if (!retained) return;
    for (const [otherKey, other] of this.localImageUrls) {
      if (otherKey !== key && other.threadId === retained.threadId) other.requestKeys.delete(requestKey);
    }
    retained.requestKeys.set(requestKey, cwd === null ? null : { cwd, readAt: this.now() });
  }

  private consumeLocalImageAttempt(threadId: string) {
    const now = this.now();
    this.localImageGlobalAttempts = this.localImageGlobalAttempts
      .filter(timestamp => timestamp > now - LOCAL_IMAGE_ATTEMPT_WINDOW_MS);
    const previous = lruGet(this.localImageAttempts, threadId) ?? [];
    const attempts = previous.filter(timestamp => timestamp > now - LOCAL_IMAGE_ATTEMPT_WINDOW_MS);
    if (attempts.length >= LOCAL_IMAGE_ATTEMPT_MAX || this.localImageGlobalAttempts.length >= LOCAL_IMAGE_GLOBAL_ATTEMPT_MAX)
      throw new LocalImageAttemptLimitError('Image unavailable: too many project image reads were attempted for this conversation; try again later.');
    attempts.push(now);
    this.localImageGlobalAttempts.push(now);
    lruSet(this.localImageAttempts, threadId, attempts, LOCAL_IMAGE_ATTEMPT_THREADS_MAX);
    return now;
  }

  private refundLocalImageAttempt(threadId: string, timestamp: number) {
    const attempts = this.localImageAttempts.get(threadId);
    const threadIndex = attempts?.lastIndexOf(timestamp) ?? -1;
    if (attempts && threadIndex >= 0) {
      attempts.splice(threadIndex, 1);
      if (!attempts.length) this.localImageAttempts.delete(threadId);
    }
    const globalIndex = this.localImageGlobalAttempts.lastIndexOf(timestamp);
    if (globalIndex >= 0) this.localImageGlobalAttempts.splice(globalIndex, 1);
  }

  private async readLocalImage(threadId: string, path: string, requestKey: string, cwd: string | null) {
    if (!this.engine.readImageAsset) throw new Error('Image unavailable: this window cannot read project images.');
    let image: LocalImageAsset;
    let refundedContextFailure = false;
    for (;;) {
      const attempt = this.consumeLocalImageAttempt(threadId);
      try {
        image = await this.engine.readImageAsset({ sessionId: threadId, path });
        break;
      } catch (error) {
        if (!localImageContextUnknown(error)) throw error;
        if (refundedContextFailure) throw new PersistentLocalImageContextError(errorText(error));
        refundedContextFailure = true;
        // Refund only after a fresh authoritative cwd is available. An established conversation
        // whose engine still reports no folder is a persistent failure: count and cache it.
        if (!await this.refreshLocalImageContext(threadId, false)) {
          throw new PersistentLocalImageContextError(errorText(error));
        }
        this.refundLocalImageAttempt(threadId, attempt);
      }
    }
    return this.retainLocalImage(threadId, requestKey, image, cwd);
  }

  private retainLocalImage(threadId: string, requestKey: string, image: LocalImageAsset, cwd: string | null): LocalImageUrl {
    if (this.stopped) throw new Error('Image unavailable: this window has closed.');
    if (!LOCAL_IMAGE_TYPES.has(image?.mimeType) || !Number.isSafeInteger(image?.sizeBytes) || image.sizeBytes < 1 || image.sizeBytes > LOCAL_IMAGE_BYTES)
      throw new Error('Image unavailable: the native image response is invalid.');
    if (typeof image.sourcePath !== 'string' || !image.sourcePath || typeof image.fileRevision !== 'string' || !image.fileRevision)
      throw new Error('Image unavailable: the native image identity is invalid.');
    const decodeProfile = image.decodeProfile;
    if (!decodeProfile
      || !Number.isSafeInteger(decodeProfile.canvasPixels) || decodeProfile.canvasPixels < 1 || decodeProfile.canvasPixels > 40_000_000
      || !Number.isSafeInteger(decodeProfile.decodedFramePixels) || decodeProfile.decodedFramePixels < 1 || decodeProfile.decodedFramePixels > 100_000_000
      || !Number.isSafeInteger(decodeProfile.animationPixelsPerSecond) || decodeProfile.animationPixelsPerSecond < 0 || decodeProfile.animationPixelsPerSecond > 200_000_000
      || !Number.isSafeInteger(decodeProfile.frameCount) || decodeProfile.frameCount < 1 || decodeProfile.frameCount > 300
      || (decodeProfile.frameCount > 1 && decodeProfile.animationPixelsPerSecond === 0))
      throw new Error('Image unavailable: the native image decode profile is invalid.');
    const key = `${threadId}\0${image.sourcePath}`;
    const existing = this.localImageUrls.get(key);
    if (existing?.revision === image.fileRevision && existing.sizeBytes === image.sizeBytes) {
      this.bindLocalImageRequest(requestKey, key, cwd);
      this.localImageFailures.delete(requestKey);
      return existing;
    }
    let threadBytes = 0;
    let threadEntries = 0;
    const globalDecode: LocalImageDecodeProfile = { canvasPixels: 0, decodedFramePixels: 0, animationPixelsPerSecond: 0, frameCount: 0 };
    const threadDecode: LocalImageDecodeProfile = { canvasPixels: 0, decodedFramePixels: 0, animationPixelsPerSecond: 0, frameCount: 0 };
    for (const retained of this.localImageUrls.values()) {
      globalDecode.canvasPixels += retained.decodeProfile.canvasPixels;
      globalDecode.decodedFramePixels += retained.decodeProfile.decodedFramePixels;
      globalDecode.animationPixelsPerSecond += retained.decodeProfile.animationPixelsPerSecond;
      globalDecode.frameCount += retained.decodeProfile.frameCount;
      if (retained.threadId !== threadId) continue;
      threadBytes += retained.sizeBytes;
      threadEntries++;
      threadDecode.canvasPixels += retained.decodeProfile.canvasPixels;
      threadDecode.decodedFramePixels += retained.decodeProfile.decodedFramePixels;
      threadDecode.animationPixelsPerSecond += retained.decodeProfile.animationPixelsPerSecond;
      threadDecode.frameCount += retained.decodeProfile.frameCount;
    }
    const replacedBytes = existing?.sizeBytes ?? 0;
    if (!localImageRetentionFits({
      globalBytes: this.localImageBytes, globalEntries: this.localImageUrls.size,
      threadBytes, threadEntries, replacedBytes, replacing: !!existing, sizeBytes: image.sizeBytes,
    }))
      throw new Error('Image unavailable: too many project images are already open in this window.');
    const emptyDecode: LocalImageDecodeProfile = { canvasPixels: 0, decodedFramePixels: 0, animationPixelsPerSecond: 0, frameCount: 0 };
    if (!localImageDecodeRetentionFits({
      global: globalDecode, thread: threadDecode,
      replaced: existing?.decodeProfile ?? emptyDecode,
      incoming: decodeProfile,
    }))
      throw new Error('Image unavailable: project images exceed the safe decoded-image or animation budget for this window.');
    let binary: string;
    try { binary = atob(image.dataBase64); }
    catch { throw new Error('Image unavailable: the native image payload is invalid.'); }
    if (binary.length !== image.sizeBytes) throw new Error('Image unavailable: the native image size is invalid.');
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index);
    const url = URL.createObjectURL(new Blob([bytes], { type: image.mimeType }));
    if (existing) {
      URL.revokeObjectURL(existing.url);
      this.localImageBytes -= existing.sizeBytes;
    }
    const minted = {
      url, revision: image.fileRevision, sourcePath: image.sourcePath,
      sizeBytes: image.sizeBytes, decodeProfile, threadId,
      requestKeys: existing?.requestKeys ?? new Map(),
    };
    this.localImageUrls.set(key, minted);
    this.bindLocalImageRequest(requestKey, key, cwd);
    this.localImageBytes += image.sizeBytes;
    this.localImageFailures.delete(requestKey);
    return minted;
  }

  /** A conversation-bound Blob URL for a native image that passed the single Rust file policy. */
  private localImageUrl(
    threadId: string,
    path: string,
    cwd: string | null,
    manualRefreshToken?: string,
  ): Promise<LocalImageUrl> {
    if (this.stopped) return Promise.reject(new Error('Image unavailable: this window has closed.'));
    if (path.length > 4096) return Promise.reject(new Error('Image unavailable: the image path is too long.'));
    const requestKey = `${threadId}\0${path}`;
    // An accepted external image is a snapshot tied to this exact request and conversation.
    for (const image of this.localImageUrls.values()) {
      if (image.threadId === threadId && image.confirmedPath === path) return Promise.resolve(image);
    }
    const refreshKey = `${requestKey}\0${cwd ?? ''}`;
    const isManualRefresh = !!manualRefreshToken &&
      this.localImageRefreshTokens.get(refreshKey) !== manualRefreshToken;
    const reusable = (fresh: boolean) => {
      for (const image of this.localImageUrls.values()) {
        const request = image.requestKeys.get(requestKey);
        if (request && request.cwd === cwd && (!fresh || this.now() - request.readAt < LOCAL_IMAGE_REUSE_MS)) {
          return image;
        }
      }
      return undefined;
    };
    const failure = isManualRefresh ? undefined : lruGet(this.localImageFailures, requestKey);
    if (failure && failure.expiresAt > this.now()) return Promise.reject(new Error(failure.message));
    const pending = this.localImageInflight.get(requestKey);
    if (pending) {
      return isManualRefresh
        ? pending.catch(() => undefined).then(() => this.localImageUrl(threadId, path, cwd, manualRefreshToken))
        : pending;
    }
    if (this.localImageReservations.has(requestKey)) return Promise.reject(new Error('This image is awaiting confirmation.'));
    // Tool completions can refresh the same screenshot repeatedly while it is being displayed.
    const cached = isManualRefresh ? undefined : reusable(true);
    if (cached) return Promise.resolve(cached);
    if (this.localImageInflight.size >= LOCAL_IMAGE_MAX_PENDING_READS) {
      return Promise.reject(new Error('Image unavailable: the project image queue is full.'));
    }
    if (isManualRefresh) {
      lruSet(this.localImageRefreshTokens, refreshKey, manualRefreshToken!, LOCAL_IMAGE_REQUEST_CACHE_MAX);
      this.localImageFailures.delete(requestKey);
    }
    const read = this.readLocalImageWhenReady(threadId, path, requestKey, cwd)
      .catch(error => {
        if (!isManualRefresh && error instanceof LocalImageAttemptLimitError) {
          const shown = reusable(false);
          if (shown) return shown;
        }
        if (!this.stopped && !localImageContextUnknown(error)) lruSet(this.localImageFailures, requestKey, {
          message: errorText(error).slice(0, 512), expiresAt: this.now() + LOCAL_IMAGE_FAILURE_TTL_MS,
        }, LOCAL_IMAGE_REQUEST_CACHE_MAX);
        throw error;
      })
      .finally(() => {
        if (this.localImageInflight.get(requestKey) === read) this.localImageInflight.delete(requestKey);
      });
    this.localImageInflight.set(requestKey, read);
    return read;
  }

  async showExternalImage(threadId: string, path: string): Promise<boolean> {
    if (!this.engine.confirmExternalImage || this.stopped || path.length > 4096 ||
        !this.threads.has(threadId) || this.deletedThreads.has(threadId)) return false;
    const requestKey = `${threadId}\0${path}`;
    if (this.localImageInflight.has(requestKey) || this.localImageReservations.has(requestKey)) return false;
    if (!this.tryReserveLocalImage(requestKey, threadId)) {
      throw new Error('Image unavailable: the window is busy opening project images. Try again shortly.');
    }
    try {
      const image = await this.engine.confirmExternalImage({ sessionId: threadId, path });
      if (!image || this.deletedThreads.has(threadId) || !this.localImageReservations.has(requestKey)) return false;
      this.retainLocalImage(threadId, requestKey, image, null).confirmedPath = path;
      return true;
    } finally {
      this.localImageReservations.delete(requestKey);
      this.wakeLocalImageReaders();
    }
  }

  private async load() {
    await this.registerEngineSubscription(() => this.engine.subscribe(notification => this.onNotification(notification)));
    if (this.engine.subscribeQuestions) await this.registerEngineSubscription(() => this.engine.subscribeQuestions!(question => this.onQuestion(question)));
    if (this.engine.subscribeStatus) await this.registerEngineSubscription(() => this.engine.subscribeStatus!(status => {
      if (status.state === 'ready') void this.onEngineReady();
      else if (status.state === 'restarting' || status.state === 'unavailable' || status.state === 'stopped' || status.state === 'failed') this.onEngineLost();
    }));
    void this.engine.availableProjectEditors?.().then(editors => {
      if (this.stopped) return;
      this.availableEditors = editors;
      this.configChanged();
    }).catch(() => undefined);
    if (this.engine.createNamedProject) {
      void this.engine.newProjectsRoot?.().then(root => {
        if (this.stopped || !root) return;
        this.newProjectsRoot = root;
        this.configChanged();
      }).catch(() => undefined);
    }
    if (this.engine.keybindingsDisk && this.localSettings) {
      this.unsubscribers.push(this.localSettings.watchKeybindings(pathChanged => {
        if (pathChanged) this.configChanged();
        const state = this.localSettings?.keybindingState();
        if (state && (!pathChanged || state.issues.length)) this.emitKeybindings(state);
      }));
    }
    // Provider probes and settings are independent of the shell. In particular, a slow CLI health check must not
    // keep T3 from showing the window. Access remains fail-closed and alone gates the authoritative
    // session inventory and prompt traffic.
    for (const executor of HOH_EXECUTORS) void this.bootstrapDiscovery(executor);
    const sessions = this.readAccess().then(async accessRead => {
      this.configChanged();
      if (!accessRead) void this.retryAccessConfiguration();
    });
    const inventory = this.loadSessions();
    // Preserve the single-snapshot fast path when session/list answers immediately, without letting a slow or
    // wedged bridge own startup: after one event-loop turn T3 receives the explicit pending placeholder instead.
    await Promise.race([Promise.all([sessions, inventory]), new Promise<void>(resolve => setTimeout(resolve, 0))]);
    // The first config, lifecycle and empty shell snapshots are usable immediately. Both engine reads reconcile
    // them in the background, so even a stuck session/list cannot hold the T3 window behind a bridge timeout.
  }

  private async bootstrapDiscovery(executor: HohExecutor) {
    const generation = this.discoveryGeneration[executor];
    const started = this.now();
    for (let attempt = 0; attempt <= this.loadRetries; attempt++) {
      if (attempt > 0) await new Promise<void>(resolve => { const timer: any = setTimeout(resolve, this.loadRetryMs); timer?.unref?.(); });
      if (this.stopped || generation !== this.discoveryGeneration[executor]) return;
      if (await this.readProvider(executor, 'startup')) return;
    }
    if (this.stopped || generation !== this.discoveryGeneration[executor]) return;
    const seconds = Math.max(1, Math.ceil((this.now() - started) / 1000));
    const waited = `${seconds} ${seconds === 1 ? 'second' : 'seconds'}`;
    const name = this.provider(executor).displayName;
    this.discoveryFailures[executor] = `HoH could not run the ${name} health check after waiting ${waited} for the engine. Press Refresh to try again.`;
    this.checkedAt[executor] = this.iso();
    this.configChanged();
  }

  private async retryAccessConfiguration() {
    for (let attempt = 0; attempt < this.loadRetries && !this.stopped && this.mode === null; attempt++) {
      await new Promise<void>(resolve => { const timer: any = setTimeout(resolve, this.loadRetryMs); timer?.unref?.(); });
      if (this.stopped) return;
      if (await this.readAccess()) {
        this.configChanged();
        await this.loadSessions();
        return;
      }
      this.configChanged();
    }
  }

  /** Session metadata retries do not sit behind Claude discovery. */
  private loadSessions() {
    return this.retrySessions();
  }

  private retrySessions(inventoryGeneration = this.sessionInventoryGeneration) {
    const processGeneration = this.accessProcessGeneration;
    const current = this.sessionRetryInFlight.get(inventoryGeneration);
    if (current) return current;
    const promise = (async () => {
      let answered = false;
      for (let attempt = 0; attempt <= this.loadRetries && !this.stopped
        && processGeneration === this.accessProcessGeneration
        && inventoryGeneration === this.sessionInventoryGeneration; attempt++) {
        if (attempt > 0) {
          await new Promise<void>(resolve => { const timer: any = setTimeout(resolve, this.loadRetryMs); timer?.unref?.(); });
          if (this.stopped || processGeneration !== this.accessProcessGeneration
            || inventoryGeneration !== this.sessionInventoryGeneration) return;
        }
        if (await this.readSessions(inventoryGeneration, undefined, answered)) {
          answered = true;
          // One follow-up scan covers an initially partial list during engine handover.
          if (attempt > 0) break;
        }
      }
      if (this.stopped || processGeneration !== this.accessProcessGeneration
        || inventoryGeneration !== this.sessionInventoryGeneration) return;
      if (!answered && !this.sessionListFailure) this.publishSessionListFailure('Atelier could not confirm the chat list after repeated attempts. Retry after the engine reconnects.');
    })().finally(() => {
      if (this.sessionRetryInFlight.get(inventoryGeneration) === promise) this.sessionRetryInFlight.delete(inventoryGeneration);
    });
    this.sessionRetryInFlight.set(inventoryGeneration, promise);
    return promise;
  }

  private publishSessionListFailure(message?: string) {
    if (this.sessionListFailure === message) return;
    this.sessionListFailure = message;
    if (typeof window !== 'undefined') {
      (window as Window & { __HOH_SESSION_LIST_FAILURE__?: string }).__HOH_SESSION_LIST_FAILURE__ = message;
      window.dispatchEvent(new Event('hoh-session-list-status'));
    }
    this.configChanged();
  }

  private readProvider(executor: HohExecutor, kind: 'startup' | 'refresh' | 'observe' = 'observe'): Promise<HarnessDiscovery | null> {
    const pending = this.discoveryInFlight[executor];
    if (pending && (kind !== 'refresh' || pending.explicit)) return pending.promise;
    if (kind === 'refresh') this.discoveryGeneration[executor]++;
    const generation = this.discoveryGeneration[executor];
    const current = () => !this.stopped && generation === this.discoveryGeneration[executor];
    const promise = this.engine.request('hoh/executor/discover', { executor })
      .then((found: HarnessDiscovery) => {
        if (!current()) return null;
        if (!found || typeof found.installed !== 'boolean') throw new Error('The engine returned an invalid provider check.');
        const cachedModes = this.discoveries.codex?.supportedRuntimeModes;
        // An unsuccessful or partial read cannot lift restrictions established by a previous check.
        const policyUnknown = !found.installed || found.versionStatus === 'unsupported'
          || !!found.detail || !!found.warning || !!found.failure || found.models.length === 0;
        this.discoveries[executor] = executor === 'codex' && cachedModes !== undefined
          && found.supportedRuntimeModes === undefined && policyUnknown
          ? { ...found, supportedRuntimeModes: cachedModes } : found;
        delete this.discoveryFailures[executor];
        this.checkedAt[executor] = this.iso();
        this.updateCatalog(executor);
        if (executor === 'codex') this.normalizeCodexSelection();
        this.configChanged();
        return this.discoveries[executor];
      })
      .catch(error => {
        if (current() && kind !== 'startup') {
          const label = this.provider(executor).displayName;
          this.discoveryFailures[executor] = `Could not check ${label}. ${englishError(error, 'The engine did not answer. Retry the provider check.')}`;
          this.checkedAt[executor] = this.iso();
          this.configChanged();
        }
        return null;
      })
      .finally(() => {
        if (this.discoveryInFlight[executor]?.promise === promise) delete this.discoveryInFlight[executor];
      });
    this.discoveryInFlight[executor] = { explicit: kind === 'refresh', promise };
    return promise;
  }

  private provider(executor: HohExecutor) {
    const found = this.discoveries[executor];
    const checkedAt = this.checkedAt[executor] ?? NEVER_CHECKED;
    const failure = this.discoveryFailures[executor];
    if (executor === 'claude') return claudeProvider(found, checkedAt, this.mode !== null, failure);
    if (executor === 'codex') return codexProvider(found, checkedAt, failure);
    return fullAccessProvider(executor, found, checkedAt, this.mode !== null, failure);
  }

  private updateCatalog(executor: HohExecutor) {
    for (const threadId of this.catalogPending) {
      const thread = this.threads.get(threadId);
      if (thread?.executor !== executor) continue;
      this.catalogPending.delete(threadId);
      if (!thread.hasConfirmedModel) {
        thread.setDisplayModel(this.model(executor));
        this.changed(threadId);
      }
    }
  }

  private async readAccess(): Promise<boolean> {
    const accessGeneration = ++this.accessGeneration;
    const modeRevision = this.modeRevision;
    const modelRevision = this.modelRevision;
    try {
      // The selected executor/model is global and is returned from either registered harness. Claude
      // is the stable bootstrap query; per-session reads below recover each row's exact executor/mode.
      const access = await this.engine.request('hoh/executor/access/get', { executor: 'claude' });
      const mode = exactMode(access?.runtimeMode) ?? exactMode(access?.mode);
      if (!mode) throw new Error('The engine returned an unknown executor access mode.');
      if (accessGeneration !== this.accessGeneration) return this.mode !== null;
      if (modelRevision === this.modelRevision) {
        if (isHohExecutor(access?.selected?.executor)) this.selectedExecutor = access.selected.executor;
        if (typeof access?.selected?.model === 'string' && access.selected.model) this.selectedModel = access.selected.model;
      }
      if (modeRevision === this.modeRevision) {
        this.mode = mode;
        this.accessError = null;
      }
      this.normalizeCodexSelection();
      return true;
    } catch (error) {
      if (accessGeneration !== this.accessGeneration || modeRevision !== this.modeRevision) return this.mode !== null;
      this.mode = null;
      this.accessError = errorText(error) || 'Executor access mode is unavailable.';
      return false;
    }
  }

  private async requireAccess(): Promise<HohAccessMode> {
    if (this.mode !== null || await this.readAccess()) return this.mode as HohAccessMode;
    throw new Error(this.accessError ?? 'Executor access mode is unavailable.');
  }

  private async onEngineReady() {
    const previousEngineLost = this.engineReconnecting;
    this.engineReconnecting = false;
    const inventoryGeneration = ++this.sessionInventoryGeneration;
    this.resetSessionInventory();
    // Inventory is independent of provider discovery and the global access read. In particular,
    // a slow CLI probe after the engine connects must not delay the authoritative welcome and rows.
    const retry = HOH_EXECUTORS.filter(executor => previousEngineLost || this.discoveryFailures[executor] !== undefined);
    const discovery = Promise.all(retry.map(executor => this.readProvider(executor, 'refresh')));
    const access = this.readAccess().then(accessRead => {
      this.configChanged();
      if (accessRead) this.flush();
    });
    const recovery = [...this.threads.values()].filter(thread => {
      if (this.kimiUnconfirmedSends.has(thread)) this.kimiHistoryRecovery.add(thread);
      return thread.loaded || this.kimiHistoryRecovery.has(thread)
        || [...thread.observedNativeSubagentTimelines()].some(child => this.threadSinks.has(child.id));
    });
    await Promise.all([discovery, access, this.retrySessions(inventoryGeneration), ...recovery.map(thread => this.reconcileAfterReconnect(thread))]);
  }

  private async reconcileAfterReconnect(thread: ThreadModel) {
    if (this.kimiHistoryRecovery.has(thread)) return this.recoverKimiHistory(thread);
    if (this.stopped || this.threads.get(thread.id) !== thread) return;
    const journal = this.journalFor(thread);
    try {
      if (this.reconnectingQueues.has(thread)) await this.ensureSessionResumed(thread.id, true).catch(() => undefined);
      await this.replayJournal(thread, journal);
      if (!this.currentJournal(thread, journal)) return;
      this.reconcileQueuedPrompts(thread);
      if (thread.hasGappedStreams()) this.scheduleGapRecovery(thread);
      this.changed(thread.id);
    } catch { /* A later ready event or gap retry will reconcile the durable tail. */ }
  }

  private reconcileQueuedPrompts(thread: ThreadModel) {
    const queued = this.reconnectingQueues.get(thread);
    if (!queued) return;
    this.reconnectingQueues.delete(thread);
    for (const id of queued) {
      if (!thread.isQueuedMessage(id) || thread.hasJournalQueuedMessage(id)) continue;
      thread.sendFailed(id, this.now(), { code: 'queue-recovery', message: 'Atelier could not confirm this queued message after reconnecting.' });
      const attempt = this.sendAttempts.get(id);
      if (attempt?.threadId === thread.id) { attempt.pending = false; attempt.visible = true; }
    }
    this.saveSendAttempts();
  }

  private scheduleGapRecovery(thread: ThreadModel, delay = this.loadRetryMs) {
    if (!thread.hasGappedStreams() || this.stopped || this.threads.get(thread.id) !== thread) return;
    const journal = this.journalFor(thread);
    if (journal.retryTimer) return;
    journal.retryTimer = setTimeout(() => {
      journal.retryTimer = undefined;
      if (!thread.hasGappedStreams() || this.stopped || this.threads.get(thread.id) !== thread) return;
      const nextDelay = Math.min(Math.max(delay * 2, this.loadRetryMs), 5_000);
      void this.replayJournal(thread, journal).then(() => {
        this.changed(thread.id);
        this.scheduleGapRecovery(thread, nextDelay);
      }, () => this.scheduleGapRecovery(thread, nextDelay));
    }, delay);
    (journal.retryTimer as any).unref?.();
  }

  private resetSessionInventory() {
    this.sessionInventory.queue.clear();
    this.sessionInventory = newSessionInventory();
  }

  private async readSessions(requestGeneration = this.sessionInventoryGeneration, onInventory?: () => void, refreshBindings = true): Promise<boolean> {
    const inventory = this.sessionInventory;
    const processGeneration = this.accessProcessGeneration;
    const isCurrent = () => !this.stopped && processGeneration === this.accessProcessGeneration
      && requestGeneration === this.sessionInventoryGeneration
      && (inventoryGeneration === undefined || inventoryGeneration >= this.latestSessionListGeneration);
    const pruneCandidates = new Map(this.threads);
    let sessions: any[] = [];
    let diagnostics: typeof this.sessionDiagnostics = [];
    let inventoryComplete = false;
    let inventoryGeneration: number | undefined;
    try {
      const result = await this.engine.request('session/list', { headersOnly: true }).catch(error => {
        const { code } = hostFailure(error);
        if (code !== 'refused' && code !== 'unavailable') throw error;
        return this.engine.request('session/list', {});
      });
      if (!Array.isArray(result?.sessions)) return false;
      sessions = result.sessions;
      inventoryGeneration = Number.isSafeInteger(result?.inventoryGeneration) && result.inventoryGeneration > 0
        ? result.inventoryGeneration : undefined;
      inventoryComplete = result.inventoryComplete === true && inventoryGeneration !== undefined
        && (result.diagnostics === undefined || (Array.isArray(result.diagnostics) && result.diagnostics.length === 0));
      if (Array.isArray(result?.diagnostics)) {
        for (const entry of result.diagnostics.slice(0, 100)) {
          if (typeof entry?.state !== 'string' || entry.state.length === 0 || entry.state.length > 64) continue;
          const id = typeof entry.id === 'string' && /^[A-Za-z0-9._:-]{1,80}$/.test(entry.id) ? entry.id : undefined;
          const recoveryCandidates = entry.state === 'duplicate-id' && Array.isArray(entry.recoveryCandidates)
            ? entry.recoveryCandidates.slice(0, 32).filter((candidate: any) =>
              typeof candidate?.version === 'string' && /^sha256:[a-f0-9]{64}$/.test(candidate.version)
              && Number.isSafeInteger(candidate.copyNumber) && candidate.copyNumber > 0
              && Number.isSafeInteger(candidate.createdAt) && Number.isSafeInteger(candidate.formatVersion)
              && Number.isSafeInteger(candidate.sizeBytes) && candidate.sizeBytes >= 0)
              .map((candidate: any) => ({ copyNumber: candidate.copyNumber, version: candidate.version, createdAt: candidate.createdAt, formatVersion: candidate.formatVersion, sizeBytes: candidate.sizeBytes }))
            : [];
          diagnostics.push({ state: entry.state, ...(id === undefined ? {} : { id }), ...(recoveryCandidates.length ? { recoveryCandidates } : {}) });
        }
      }
    } catch { return false; }
    if (!isCurrent()) return false;
    const metadata = this.threadMetadata.readInventory();
    if (!metadata) {
      this.publishSessionListFailure('Atelier cannot read saved chat settings. Retry to load the chat list and archive.');
      return false;
    }
    const deferredSessionCache = this.deferredSessionCache;
    if (deferredSessionCache) {
      for (const thread of this.threads.values()) this.applyThreadMetadata(thread, metadata[thread.id] ?? {});
      this.restoreSessionCache(deferredSessionCache, metadata);
      // A complete inventory can also prune absent rows from the newly hydrated cache.
      for (const id of this.restored) pruneCandidates.set(id, this.threads.get(id)!);
      this.deferredSessionCache = undefined;
      this.homeChanged();
    }
    this.publishSessionListFailure();
    if (inventoryGeneration !== undefined && inventoryGeneration < this.latestSessionListGeneration) return false;
    if (inventoryGeneration !== undefined) this.latestSessionListGeneration = inventoryGeneration;
    inventoryComplete = inventoryComplete && inventoryGeneration === this.latestSessionListGeneration;
    const listedIds = new Set((Array.isArray(sessions) ? sessions : []).flatMap(session => typeof session?.id === 'string' && session.id ? [session.id] : []));
    const diagnosticsChanged = JSON.stringify(this.sessionDiagnostics) !== JSON.stringify(diagnostics);
    this.sessionDiagnostics = diagnostics;
    if (diagnosticsChanged) this.configChanged();
    let inventoryChanged = false;
    // Publish every row before access/get: an unanswered read must not hide other conversations
    // or an approval that arrives for one of them.
    for (const session of sessions) {
      if (typeof session?.id !== 'string' || !session.id || this.deletedThreads.has(session.id)) continue;
      const at = Number(session.updatedAt) || this.startedAt;
      const createdAt = Number.isSafeInteger(session.createdAt) && session.createdAt >= 0 ? session.createdAt : at;
      const existing = this.threads.get(session.id);
      if (existing) {
        existing.createdAt = createdAt;
        existing.sideChat = this.readSideChat(session.sideChat) ?? existing.sideChat;
        const forkChanged = existing.setForkOrigin(session.forkOrigin);
        const delegationChanged = existing.setDelegation(session.delegation);
        const archivedAt = metadata[existing.id]?.archivedAt;
        const archiveChanged = (typeof archivedAt === 'number' || archivedAt === null) && existing.archivedAt !== archivedAt;
        if (archiveChanged) existing.archivedAt = archivedAt;
        if (this.restored.delete(session.id)) {
          this.applyListedTitle(existing, session);
          this.applyThreadMetadata(existing, metadata[existing.id] ?? {});
          existing.updatedAt = Math.max(existing.updatedAt, at);
          inventoryChanged = true;
          if (this.sessionsKnown) this.changed(session.id);
        } else if (this.applyListedTitle(existing, session, false) || forkChanged || delegationChanged || archiveChanged) {
          inventoryChanged = true;
          this.changed(session.id);
        }
        continue;
      }
      const provisional = new ThreadModel({
        id: session.id, title: this.titles.get(session.id) ?? (typeof session.title === 'string' ? session.title : ''),
        createdAt, updatedAt: at, model: 'unknown', mode: 'confirm', executor: 'claude', bindingKnown: false,
        projectId: this.homeOf(session.id),
      });
      provisional.sideChat = this.readSideChat(session.sideChat);
      provisional.setForkOrigin(session.forkOrigin);
      provisional.setDelegation(session.delegation);
      this.applyListedTitle(provisional, session);
      this.applyThreadMetadata(provisional, metadata[session.id] ?? {});
      this.threads.set(session.id, provisional);
      inventoryChanged = true;
      if (this.homeOf(session.id) === HOH_PROJECT_ID) this.showProject();
      if (this.shellSinks.size) this.changed(session.id);
    }
    if (inventoryComplete) {
      for (const [id, thread] of this.threads) {
        if (listedIds.has(id) || pruneCandidates.get(id) !== thread || this.deletingThreads.has(id)
          || this.creatingThreads.has(id) || this.creatingEditBranches.has(id) || thread.running
          || thread.activeRunId() || thread.loaded && thread.userMessageCount() === 0) continue;
        this.threads.delete(id);
        this.terminals?.forgetThread(id);
        this.resumedSessions.delete(id);
        this.sessionAccessKnown.delete(id);
        this.sequence++;
        for (const sink of this.shellSinks) sink.emit({ kind: 'thread.removed', sequence: this.sequence,
          location: thread.archivedAt === null ? 'active' : 'archive', threadId: id });
        this.homeChanged();
        inventoryChanged = true;
      }
    }
    // Restore only after inventory has created the cold threads, so the first
    // notification cannot turn an existing conversation into a new, empty chat.
    if (inventory.restoringApprovals === undefined && this.engine.pendingApprovals) {
      const resolved = inventory.restoringApprovals = new Set<string>();
      void this.engine.pendingApprovals().then(pending => {
        if (this.stopped || processGeneration !== this.accessProcessGeneration || inventory !== this.sessionInventory) return;
        for (const params of pending) {
          if (resolved.has(params.approvalId)) continue;
          // A live tool prompt is authoritative even if history already inferred a stop.
          this.threads.get(params.sessionId)?.setRunning(true, this.now());
          this.onNotification({ method: 'approval.pending', params });
        }
      }).catch(() => { /* Older hosts only support live delivery. */ })
        .finally(() => { inventory.restoringApprovals = null; });
    }
    onInventory?.();
    // The headers are authoritative independently of the slower per-chat access reads.
    for (const session of sessions) {
      const thread = this.threads.get(session?.id);
      if (!thread || this.deletedThreads.has(thread.id) || this.creatingEditBranches.has(thread.id)) continue;
      const updatedAt = Number(session.updatedAt) || this.startedAt;
      const previous = inventory.checks.get(thread);
      if (previous?.updatedAt === updatedAt && (!refreshBindings || !previous.confirmed)) {
        if (refreshBindings) previous.retryAfterFailure = true;
        continue;
      }
      const check = { updatedAt, confirmed: false };
      inventory.checks.set(thread, check);
      if (thread.loaded && this.threadSinks.has(thread.id)) void this.readSelectedBinding(thread);
      else inventory.queue.set(thread, check);
    }
    const readers: Promise<void>[] = [];
    while (inventory.readers < INVENTORY_READERS && inventory.queue.size) readers.push(this.readListedBindings(inventory));
    if (!this.sessionsKnown && readers.length) {
      let timer: ReturnType<typeof setTimeout>;
      await Promise.race([Promise.all(readers), new Promise<void>(resolve => { timer = setTimeout(resolve, 0); })]);
      clearTimeout(timer!);
    }
    if (!isCurrent()) return false;
    if (inventoryChanged) this.save();
    if ([...this.threads.values()].some(thread => thread.projectId === HOH_PROJECT_ID)) this.showProject();
    this.sessionsReady();
    // History enriches Home and list rows, but metadata is enough to render and select a conversation. Start it
    // only after the authoritative bootstrap frames have been queued: this keeps first paint ahead of disk I/O
    // and lets an immediate Add project win over stale folder inference from an old history.
    this.schedulePeekToday();
    void this.refreshTrashEntries();
    return true;
  }

  /** An open conversation can revalidate its binding even when every inventory reader is stalled. */
  private readSelectedBinding(thread: ThreadModel, refresh = false): Promise<void> | undefined {
    if (this.engineReconnecting) return;
    const inventory = this.sessionInventory;
    const listed = inventory.checks.get(thread);
    if (!refresh) {
      if (listed?.confirmed) return;
      // Chats first seen in a live notification already have a binding read and retry on launch.
      if (!listed && (thread.bindingKnown || thread.builtin || this.notificationAccess.has(thread.id))) return;
    }
    if (listed?.openRead && !listed.confirmed) return listed.openRead;
    const check: ListedBinding = { updatedAt: listed?.updatedAt ?? thread.updatedAt, confirmed: false };
    if (listed?.retryAfterFailure) check.retryAfterFailure = true;
    if (!thread.loaded && listed && !listed.confirmed && !listed.openRead && !inventory.queue.has(thread)) check.fallback = listed;
    inventory.checks.set(thread, check);
    inventory.queue.delete(thread);
    check.openRead = this.readListedBindings(inventory, new Map([[thread, check]])).then(() => {
      if (this.stopped || this.engineReconnecting || this.threads.get(thread.id) !== thread) return;
      if (this.sessionInventory !== inventory) return this.readSelectedBinding(thread, true);
      const current = inventory.checks.get(thread);
      // A newer inventory row can replace the read a command joined. Follow it until the
      // current row is decided, even when the previous RPC returned successfully.
      if (current && !current.confirmed && current !== check && current !== check.fallback) return this.readSelectedBinding(thread);
    });
    return check.openRead;
  }

  private async readListedBindings(inventory: ReturnType<typeof newSessionInventory>, queue = inventory.queue) {
    const background = queue === inventory.queue;
    if (background) inventory.readers++;
    const catalogUpdates: Promise<void>[] = [];
    try {
      while (!this.stopped && this.sessionInventory === inventory) {
        const next = queue.entries().next().value;
        if (!next) break;
        const [thread, check] = next;
        queue.delete(thread);
        if (this.threads.get(thread.id) !== thread || this.deletedThreads.has(thread.id)) continue;
        // A closed built-in chat has no stored executor binding. Only resume a selected
        // chat so the replacement engine can identify its live agent.
        if (!background && thread.loaded && !thread.builtin && !thread.bindingKnown && !this.resumedSessions.has(thread.id)) {
          await this.ensureSessionResumed(thread.id, true).catch(() => undefined);
          if (this.stopped || this.sessionInventory !== inventory || this.threads.get(thread.id) !== thread) continue;
        }
        const modeGeneration = this.modeGenerations.get(thread.id) ?? 0;
        const accessRevision = this.nextSessionAccessRevision(thread.id);
        let access: ExecutorAccessGetResult | undefined;
        let readFailed = false;
        try { access = await this.engine.request('hoh/executor/access/get', { executor: background ? 'codex' : thread.executor, sessionId: thread.id }); }
        catch { readFailed = true; }
        const own = access?.session;
        const builtin = own?.builtin === true && own.executor == null && own.runtimeMode == null;
        const external = isHohExecutor(own?.executor) && exactMode(own?.runtimeMode) ? own.executor : null;
        if (!own || (!builtin && !external)) {
          if (this.stopped || this.sessionInventory !== inventory || this.threads.get(thread.id) !== thread) continue;
          const current = inventory.checks.get(thread);
          if (current?.fallback === check) delete current.fallback;
          if (current === check) {
            const hadBinding = thread.bindingKnown || thread.builtin;
            const needsNewProof = (thread.loaded && hadBinding) || (!background && (thread.loaded || !readFailed));
            if (needsNewProof &&
                (this.modeGenerations.get(thread.id) ?? 0) === modeGeneration &&
                accessRevision >= (this.sessionAccessApplied.get(thread.id) ?? 0)) {
              this.sessionAccessApplied.set(thread.id, accessRevision);
              this.sessionAccessKnown.delete(thread.id);
              if (hadBinding) {
                this.notificationAccess.delete(thread.id);
                thread.clearBinding();
                this.changed(thread.id);
              }
            }
            if (readFailed && check.fallback) {
              if (check.retryAfterFailure) check.fallback.retryAfterFailure = true;
              inventory.checks.set(thread, check.fallback);
            } else if (check.retryAfterFailure) {
              // The follow-up list already arrived during this read. Consume its retry once.
              const retry = { updatedAt: check.updatedAt, confirmed: false };
              inventory.checks.set(thread, retry);
              inventory.queue.set(thread, retry);
              if (!background && inventory.readers < INVENTORY_READERS) void this.readListedBindings(inventory);
            } else inventory.checks.delete(thread);
          }
          continue;
        }
        const executor = external ?? thread.executor;
        const explicitModel = typeof own.model === 'string' && own.model && own.model !== 'unknown' ? own.model : undefined;
        const publish = () => {
          const current = inventory.checks.get(thread);
          if (current !== check) {
            // A successful post-resume read takes precedence. If it fails, a still-current
            // pre-resume reply can recover the session's last confirmed provider and model.
            if (current?.fallback === check && !current.confirmed) void current.openRead?.then(publish);
            return;
          }
          if (this.stopped || this.sessionInventory !== inventory || this.threads.get(thread.id) !== thread ||
              (this.modeGenerations.get(thread.id) ?? 0) !== modeGeneration ||
              accessRevision < (this.sessionAccessApplied.get(thread.id) ?? 0)) {
            inventory.checks.delete(thread);
            return;
          }
          const previousModel = thread.hasConfirmedModel && thread.executor === executor && thread.builtin === builtin
            ? thread.model : undefined;
          let confirmedModel = explicitModel ?? previousModel;
          if (executor === 'kimi') {
            const retained = background && explicitModel && thread.loaded ? previousModel : undefined;
            confirmedModel = this.preferredKimiModel(thread.id, executor) ?? retained ?? explicitModel
              ?? thread.latestKimiJournalModel() ?? previousModel;
          }
          const model = confirmedModel ?? (executor === 'kimi' ? 'default' : this.model(executor));
          if (!confirmedModel && executor !== 'kimi' && !this.discoveries[executor]) this.catalogPending.add(thread.id);
          else this.catalogPending.delete(thread.id);
          const mode = effectiveSessionMode(own, thread.mode);
          const runningInteraction = runningInteractionMode(own);
          check.confirmed = true;
          delete check.fallback;
          delete check.retryAfterFailure;
          this.sessionAccessApplied.set(thread.id, accessRevision);
          this.sessionAccessKnown.add(thread.id);
          if (thread.bindingKnown !== Boolean(external) || thread.builtin !== builtin || thread.executor !== executor || thread.model !== model ||
              thread.hasConfirmedModel !== Boolean(confirmedModel) ||
              thread.mode !== mode || (runningInteraction !== null && thread.runningInteractionMode !== runningInteraction)) {
            const codexBindingArrived = !thread.bindingKnown && external === 'codex';
            thread.bindingKnown = Boolean(external);
            thread.builtin = builtin;
            thread.executor = executor;
            if (confirmedModel) thread.model = confirmedModel;
            else thread.setDisplayModel(model);
            thread.mode = mode;
            if (runningInteraction !== null) thread.setRunningInteractionMode(runningInteraction);
            if (thread.loaded || (background && this.shellSinks.size)) this.changed(thread.id);
            else if (background) { this.inventorySavePending = true; this.scheduleFlush(); }
            if (codexBindingArrived) this.maybeGenerateAutomaticTitle(thread);
          }
        };
        // Closed native sessions may have no stored model. Publish their provider's actual default
        // once its probe completes, without tying up an inventory RPC slot while it runs.
        const catalog = !explicitModel && external && external !== 'claude' && external !== 'kimi' && !this.discoveries[external]
          ? this.discoveryInFlight[external]?.promise : undefined;
        if (catalog && background) catalogUpdates.push(catalog.then(publish));
        else publish();
      }
    } finally { if (background) inventory.readers--; }
    await Promise.all(catalogUpdates);
  }

  private async refreshTrashEntries() {
    try {
      const result = await this.engine.request('session/trash/list', {});
      if (!Array.isArray(result?.entries)) return;
      const next = new Map<string, { entryId: string; id: string; title: string; createdAt: number; projectId: string; archivedAt: number | null }>();
      for (const entry of result.entries.slice(0, 1000)) {
        if (typeof entry?.entryId !== 'string' || !entry.entryId || typeof entry?.id !== 'string' || !entry.id
          || !Number.isSafeInteger(entry.createdAt) || entry.createdAt < 0) continue;
        const previous = this.trashedChats.get(entry.id);
        next.set(entry.id, {
          entryId: entry.entryId, id: entry.id, title: previous?.title ?? entry.id,
          createdAt: previous?.createdAt ?? entry.createdAt, projectId: previous?.projectId ?? this.homeOf(entry.id),
          archivedAt: previous?.archivedAt ?? null,
        });
      }
      if (JSON.stringify([...next.values()]) === JSON.stringify([...this.trashedChats.values()])) return;
      this.trashedChats.clear();
      for (const [id, entry] of next) this.trashedChats.set(id, entry);
      this.save();
      this.homeChanged();
      this.flush();
    } catch { /* Older engines may not expose their recoverable trash yet. */ }
  }

  private isDamagedChat(threadId: string) {
    return this.sessionDiagnostics.some(entry => entry.id === threadId
      && ['unreadable-session', 'corrupt-generation', 'unreadable-generation'].includes(entry.state));
  }

  private async quarantineChat(threadId: string, title: string) {
    await this.start();
    const thread = this.threads.get(threadId);
    if (!thread || !this.isDamagedChat(threadId)) throw new Error('Only a diagnosed damaged chat can be moved to quarantine.');
    if (this.deletingThreads.has(threadId)) throw new Error('This chat is already being moved.');
    const entry = { entryId: '', id: thread.id, title: thread.titleText() || title, createdAt: thread.createdAt,
      projectId: thread.projectId, archivedAt: thread.archivedAt };
    const previous = this.trashedChats.get(threadId);
    this.trashedChats.set(threadId, entry);
    if (!this.save()) {
      if (previous) this.trashedChats.set(threadId, previous); else this.trashedChats.delete(threadId);
      throw new Error('This chat was not moved because its title and project could not be saved. Retry saving window data first.');
    }
    this.deletingThreads.add(threadId);
    try {
      await this.engine.request('session/quarantine', { sessionId: threadId });
      this.threads.delete(threadId);
      this.terminals?.forgetThread(threadId);
      this.deletedThreads.add(threadId);
      this.deletingThreads.delete(threadId);
      this.save();
      this.changed(threadId);
      this.flush();
      await this.refreshTrashEntries();
    } catch (error) {
      this.deletingThreads.delete(threadId);
      if (previous) this.trashedChats.set(threadId, previous); else this.trashedChats.delete(threadId);
      this.save();
      throw error;
    }
  }

  private async restoreTrashEntry(entryId: string) {
    if (typeof entryId !== 'string' || !entryId || entryId.length > 256) throw new Error('Choose a valid trashed chat.');
    const entry = [...this.trashedChats.values()].find(candidate => candidate.entryId === entryId);
    if (!entry) throw new Error('This trashed chat is no longer available. Refresh the list and try again.');
    const result = await this.engine.request('session/trash/restore', { entryId });
    if (result?.sessionId !== entry.id) throw new Error('Atelier could not confirm the restored chat.');
    this.trashedChats.delete(entry.id);
    this.deletedThreads.delete(entry.id);
    this.homes.set(entry.id, entry.projectId);
    this.titles.set(entry.id, entry.title);
    this.save();
    await this.readSessions();
    this.homeChanged();
    this.flush();
    return entry.id;
  }

  async restoreSessionCopy(sessionId: string, version: string): Promise<string> {
    if (!/^[A-Za-z0-9._:-]{1,80}$/.test(sessionId) || !/^sha256:[a-f0-9]{64}$/.test(version)) {
      throw new Error('Invalid saved chat recovery selection.');
    }
    const result = await this.engine.request('session/recovery/restore', { sessionId, version });
    const restoredId = typeof result?.sessionId === 'string' ? result.sessionId : '';
    if (!restoredId) throw new Error('Atelier could not confirm the restored chat.');
    await this.readSessions();
    return restoredId;
  }

  /** Finish T3's bootstrap only when the first authoritative session list (including an empty one) is known. */
  private sessionsReady() {
    if (this.sessionsKnown) return;
    this.sessionsKnown = true;
    for (const sink of this.lifecycleSinks) sink.emit(this.lifecycleWelcome('complete'));
    for (const sink of this.shellSinks) sink.emit(this.shellSnapshot());
    for (const sink of this.shellCompletionSinks) sink.emit({ kind: 'synchronized' });
    this.shellCompletionSinks.clear();
  }

  /** Coalesce repeated inventories while allowing history to start before all access reads finish. */
  private schedulePeekToday() {
    if (this.stopped || this.peekScheduled) return;
    this.peekScheduled = true;
    const timer: any = setTimeout(() => {
      this.peekScheduled = false;
      if (this.stopped) return;
      if (this.peekInFlight) { this.peekAgain = true; return; }
      this.peekInFlight = this.peekToday().finally(() => {
        this.peekInFlight = undefined;
        if (this.peekAgain) { this.peekAgain = false; this.schedulePeekToday(); }
      });
    }, 0);
    timer?.unref?.();
  }

  /**
   * The home screen lists today's chats, persisted human waits, and every session whose engine timestamp changed since its
   * last classification. Thus both old histories at upgrade and replies completed while the window was away are recovered.
   * Histories are read as events only: the chat is not opened (`session/resume`) or marked loaded.
   */
  private async peekToday() {
    const today = new Date(this.now()).toDateString();
    const waiting = new Set([...this.homeDispositions].filter(([, value]) => value.state === 'waiting').map(([threadId]) => threadId));
    const candidates = [...this.threads.values()].filter(thread => !thread.loaded && !this.peeked.has(thread.id));
    const todayThreads = candidates.filter(thread => new Date(thread.updatedAt).toDateString() === today)
      .sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 12);
    const changedWhileAway = candidates.filter(thread => (this.homeObservedAt.get(thread.id) ?? 0) < thread.updatedAt);
    const authoringEnabled = this.pluginAuthoringPrefixes.length > 0;
    const recent = [...new Map([...changedWhileAway, ...candidates.filter(thread => waiting.has(thread.id)), ...todayThreads].map(thread => [thread.id, thread])).values()]
      .sort((a, b) => b.updatedAt - a.updatedAt);
    const recentIds = new Set(recent.map(thread => thread.id));
    // Backfill older sessions from their journals, keeping the current Home work first.
    recent.push(...candidates.filter(thread => !recentIds.has(thread.id)
      && ((authoringEnabled && thread.pluginCreator === undefined) || (thread.archivedAt === null && !thread.homeProjectStats))));
    let dispositionChanged = false;
    let cursor = 0;
    const inspect = async (thread: ThreadModel) => {
      if (this.stopped) return;
      try {
        const previousPluginCreator = thread.pluginCreator;
        const journal = this.journalFor(thread);
        await this.replayJournal(thread, journal);
        if (!this.currentJournal(thread, journal) || thread.loaded) return;
        // The engine's own word on whether the chat is working (`access/get` of the chat), when it gives one.
        try {
          const generation = this.modeGenerations.get(thread.id) ?? 0;
          const processGeneration = this.accessProcessGeneration;
          const accessRevision = this.nextSessionAccessRevision(thread.id);
          const own = (await this.engine.request('hoh/executor/access/get', { executor: thread.executor, sessionId: thread.id }))?.session;
          if (own && this.currentJournal(thread, journal) && !thread.loaded
            && accessRevision >= (this.sessionAccessApplied.get(thread.id) ?? 0)
            && generation === (this.modeGenerations.get(thread.id) ?? 0) && processGeneration === this.accessProcessGeneration) {
            const boundMode = exactMode(own.runtimeMode);
            if (isHohExecutor(own.executor) && boundMode && (!thread.bindingKnown || thread.executor === own.executor)) {
              const needsModel = !thread.hasConfirmedModel;
              thread.executor = own.executor;
              thread.bindingKnown = true;
              thread.builtin = false;
              if (needsModel) this.updateModelFromBinding(thread, own.model);
              this.sessionAccessApplied.set(thread.id, accessRevision);
              this.sessionAccessKnown.add(thread.id);
              thread.mode = effectiveSessionMode(own, thread.mode);
            }
            if (own.running) {
              thread.setRunning(true, this.now());
              // Replaying an earlier completed turn clears its live mode; restore only what
              // this process reports, never the pending choice for a later turn.
              const runningMode = exactMode(own.runningRuntimeMode) ?? exactMode(own.running);
              if (runningMode && thread.bindingKnown && own.executor === thread.executor) {
                thread.mode = runningMode;
                thread.setRunningInteractionMode(own.runningRuntimeMode === 'plan' ? 'plan' : 'default');
              }
            }
          }
        } catch { /* unknown: the history decides */ }
        if (!this.currentJournal(thread, journal) || thread.loaded) return;
        this.applyThreadMetadata(thread);
        thread.settleUnfinished(this.now());
        this.maybeGenerateAutomaticTitle(thread);
        this.peeked.add(thread.id);
        if (!thread.homeProjectStats) dispositionChanged = true;
        thread.homeProjectStats = thread.projectStats();
        if (authoringEnabled) thread.pluginCreator ??= false;
        if (thread.pluginCreator !== previousPluginCreator) dispositionChanged = true;
        if (this.syncHomeDisposition(thread)) dispositionChanged = true;
        if (this.homeObservedAt.get(thread.id) !== thread.updatedAt) { this.homeObservedAt.set(thread.id, thread.updatedAt); dispositionChanged = true; }
        // Startup classification may discover an old arbitrary folder, but it must not race a person's Add project
        // by adopting that folder as the scratch workspace. It can still attach to an already known project. A bare
        // pre-turn history in an unknown folder has no Home state to announce; opening it performs the authoritative
        // load and emits its row after any project the person just added has been reconciled.
        const knownFolder = thread.cwd ? this.folderAt(thread.cwd) : undefined;
        if (thread.cwd) this.placeByFolder(thread, false);
        if (!thread.cwd || knownFolder) this.changed(thread.id);
        else this.homeChanged();
      } catch { /* no observed timestamp is recorded: a deleted/unavailable chat is retried on the next start */ }
    };
    // Keep history classification off startup's critical path and cap shared-disk pressure while still allowing
    // a slow session to overlap with the remaining Home recovery work.
    await Promise.all(Array.from({ length: Math.min(3, recent.length) }, async () => {
      while (!this.stopped && cursor < recent.length) await inspect(recent[cursor++]);
    }));
    if (this.stopped) return;
    if (dispositionChanged) this.save();
  }

  /** Only a successful resume or a live engine notification proves a cached session is open. */
  private async ensureSessionResumed(threadId: string, preserveModel = false): Promise<void> {
    if (this.deletedThreads.has(threadId)) throw new Error('This chat is being deleted.');
    this.requireWorktreeAvailable(this.threads.get(threadId)?.worktree);
    if (this.resumedSessions.has(threadId)) return;
    let pending = this.resumingSessions.get(threadId);
    if (!pending) {
      const generation = this.accessProcessGeneration;
      pending = this.engine.request('session/resume', { sessionId: threadId, ...(preserveModel ? { preserveModel } : {}) }).catch(error => {
        // The SDK distinguishes a reserved live/opening session from a disk create collision.
        // Its folder lookup joins the reserved creation instead of starting a second one.
        if (hostFailure(error).message !== `SDK session is already open or opening: ${threadId}`) throw error;
      }).then(() => {
        if (this.stopped || generation !== this.accessProcessGeneration) throw new Error('The engine changed while resuming the conversation.');
        this.resumedSessions.add(threadId);
      }).finally(() => { if (this.resumingSessions.get(threadId) === pending) this.resumingSessions.delete(threadId); });
      this.resumingSessions.set(threadId, pending);
    }
    await pending;
  }

  private journalFor(thread: ThreadModel) {
    let journal = this.journals.get(thread);
    if (!journal || journal.generation !== this.accessProcessGeneration) {
      const queueStart = journal === undefined ? undefined : thread.restartQueueReplay();
      const previousSeq = journal?.afterSeq ?? thread.sideChat?.seedEndSeq;
      journal = {
        generation: this.accessProcessGeneration,
        afterSeq: previousSeq !== undefined && queueStart !== undefined ? Math.min(previousSeq, queueStart) : previousSeq,
        ready: false,
        legacyChatTitle: journal?.legacyChatTitle,
        notifications: [], watermarks: [], delivered: 0, watermark: 0,
      };
      this.journals.set(thread, journal);
    }
    return journal;
  }

  private currentJournal(thread: ThreadModel, journal: JournalRead) {
    return !this.stopped && journal.generation === this.accessProcessGeneration && this.threads.get(thread.id) === thread;
  }

  private pendingJournal(thread: ThreadModel) {
    if (thread.loaded && !this.kimiHistoryRecovery.has(thread)) return;
    const journal = this.journalFor(thread);
    return !journal.ready && this.currentJournal(thread, journal) ? journal : undefined;
  }

  private deliverJournalNotifications(thread: ThreadModel, journal: JournalRead, end: number) {
    while (journal.delivered < end) {
      const delivery = journal.notifications[journal.delivered++];
      if ('requestId' in delivery) {
        if (thread.attributeDeferredRequest(delivery.requestId)) this.changed(thread.id);
      } else {
        this.onNotification(delivery.notification, delivery.at, true);
      }
    }
  }

  /** Home and the open chat share completed pages and the same in-flight read. */
  private replayJournal(thread: ThreadModel, journal: JournalRead) {
    if (journal.pending) return journal.pending;
    journal.ready = false;
    const pending = (async () => {
      for (;;) {
        if (!this.currentJournal(thread, journal)) throw new Error('The conversation changed while reading history.');
        const afterSeq = journal.afterSeq;
        const page = await this.engine.request('session/events', { sessionId: thread.id, limit: PAGE, ...(afterSeq === undefined ? {} : { afterSeq }) });
        if (!this.currentJournal(thread, journal)) throw new Error('The conversation changed while reading history.');
        const events = page?.events;
        if (!Array.isArray(events)) throw new Error('Invalid conversation history.');
        if (page.hasMore !== undefined && typeof page.hasMore !== 'boolean') throw new Error('Invalid conversation history pagination.');
        let nextSeq = afterSeq ?? -1;
        for (const event of events) {
          if (!Number.isSafeInteger(event?.seq) || event.seq <= nextSeq) throw new Error('Conversation history did not advance.');
          nextSeq = event.seq;
        }
        if (nextSeq !== page.nextSeq) throw new Error('Invalid conversation history cursor.');
        if (page.hasMore === true && events.length === 0) throw new Error('Conversation history did not advance.');
        let latestChatTitle: ChatTitleEvent | undefined;
        // A live message may arrive before the historical turn it belongs to. Merge ordered
        // notifications at their durable sequence, including the frames preceding that event.
        for (const event of events) {
          while (journal.watermarks[journal.watermark]?.seq <= event.seq) {
            this.deliverJournalNotifications(thread, journal, journal.watermarks[journal.watermark++].index + 1);
          }
          if (event.type === 'plugin:hoh-window/chat-title') {
            if (event.data?.sessionId === thread.id) latestChatTitle = event;
            else if (event.data?.sessionId === undefined) journal.legacyChatTitle = event;
            continue;
          }
          if (event.type === 'session/end-seed' && event.data?.inherited === true) {
            journal.legacyChatTitle = undefined;
          }
          const acceptEngineTitle = event.type === 'session/title' && this.autoTitlesEnabled && thread.builtin
            && this.canApplyEngineTitle(thread);
          this.applyThreadEvent(thread, event, acceptEngineTitle);
        }
        if (latestChatTitle) this.applyChatTitleEvent(thread, latestChatTitle);
        journal.afterSeq = nextSeq;
        if (page.hasMore === true || (page.hasMore === undefined && events.length === PAGE)) continue;
        if (journal.legacyChatTitle) {
          this.applyChatTitleEvent(thread, journal.legacyChatTitle, true);
          journal.legacyChatTitle = undefined;
        }
        journal.ready = true;
        this.deliverJournalNotifications(thread, journal, journal.notifications.length);
        journal.notifications = [];
        journal.watermarks = [];
        journal.delivered = 0;
        journal.watermark = 0;
        for (const attempt of this.sendAttempts.values()) {
          if (attempt.threadId === thread.id && (thread.hasJournalMessage(attempt.messageId)
            || thread.hasJournalQueuedMessage(attempt.messageId))) this.forgetSendAttempt(attempt.messageId);
        }
        return;
      }
    })().finally(() => { journal.pending = undefined; });
    journal.pending = pending;
    return pending;
  }

  private scheduleKimiHistoryRecovery(thread: ThreadModel, journal: JournalRead) {
    const attempt = journal.kimiRecoveryAttempts ?? 0;
    if (!this.currentJournal(thread, journal) || journal.retryTimer || attempt >= 5) return;
    journal.kimiRecoveryAttempts = attempt + 1;
    journal.retryTimer = setTimeout(() => {
      journal.retryTimer = undefined;
      void this.recoverKimiHistory(thread);
    }, Math.min(this.loadRetryMs * 2 ** attempt, 5_000));
    (journal.retryTimer as any).unref?.();
  }

  private async recoverKimiHistory(thread: ThreadModel) {
    if (!this.kimiHistoryRecovery.has(thread) || this.engineReconnecting) return;
    const journal = this.journalFor(thread);
    try {
      if (this.reconnectingQueues.has(thread)) await this.ensureSessionResumed(thread.id, true).catch(() => undefined);
      await this.replayJournal(thread, journal);
    } catch (error) {
      const { code } = hostFailure(error);
      if (code !== 'session-data-corrupt' && code !== 'session-format-unsupported' && code !== 'session-compression-unsupported') {
        this.scheduleKimiHistoryRecovery(thread, journal);
      }
      return;
    }
    if (!this.currentJournal(thread, journal) || !this.kimiHistoryRecovery.has(thread)) return;
    const sends = this.kimiUnconfirmedSends.get(thread);
    if ([...(sends?.keys() ?? [])].some(messageId => !thread.hasKimiPromptEcho(messageId)
      && !thread.hasJournalQueuedMessage(messageId))) {
      // A readable journal without this message may precede its durable write.
      this.scheduleKimiHistoryRecovery(thread, journal);
      return;
    }
    this.kimiHistoryRecovery.delete(thread);
    clearTimeout(journal.retryTimer);
    journal.retryTimer = undefined;
    journal.kimiRecoveryAttempts = undefined;
    this.kimiUnconfirmedSends.delete(thread);
    thread.finishKimiRecovery();
    this.reconcileQueuedPrompts(thread);
    thread.settleUnfinished(this.now());
    this.changed(thread.id);
  }

  /** A cached conversation can be opened before the desktop transport finishes connecting. */
  private async readThreadHistory(thread: ThreadModel, preserveModel: boolean) {
    const retryable = (error: unknown) => {
      const { code } = hostFailure(error);
      // The desktop bridge reports queue saturation and send failures as `failed`.
      return code === 'connecting' || code === 'reconnecting' || code === 'connection-interrupted'
        || code === 'failed' || code === 'session-temporary';
    };
    const sameThread = () => !this.stopped && this.threads.get(thread.id) === thread;
    for (let attempt = 0; ; attempt++) {
      const journal = this.journalFor(thread);
      if (thread.loaded && journal.ready) return journal;
      try {
        const neededResume = !this.resumedSessions.has(thread.id);
        try { await this.ensureSessionResumed(thread.id, preserveModel); }
        catch (error) {
          if (retryable(error)) throw error;
          // Already open, or recoverable as a read-only log.
        }
        const joinedEarlierRead = neededResume && journal.pending !== undefined;
        await this.replayJournal(thread, journal);
        // A slow read that began before resume may still have returned the pre-resume log.
        if (joinedEarlierRead) await this.replayJournal(thread, journal);
        if (!this.currentJournal(thread, journal)) throw new Error('The engine changed while reading the conversation.');
        return journal;
      } catch (error) {
        // Both transport errors and a replaced engine use the same bounded retry budget.
        const canRetry = journal.generation !== this.accessProcessGeneration || retryable(error);
        if (!canRetry || !sameThread() || attempt >= this.loadRetries) throw error;
        await new Promise<void>(resolve => setTimeout(resolve, this.loadRetryMs));
        if (!sameThread()) throw error;
      }
    }
  }

  /** The chat's history, read once from the engine (after a restart too: the engine keeps it on disk). */
  private async loaded(threadId: string, preserveModel = false, allowCachedTimeline = false): Promise<ThreadModel | undefined> {
    const thread = this.threads.get(threadId);
    if (thread && !thread.options && this.levels.has(threadId)) thread.options = this.levels.get(threadId);
    if (!thread || !this.sessionVisible(threadId)) return;
    if (thread.loaded) {
      if (!this.engineReconnecting && this.kimiHistoryRecovery.has(thread)) await this.recoverKimiHistory(thread);
      const checking = thread.worktree?.removed ? undefined : this.readSelectedBinding(thread);
      // Showing a cached journal is independent of permission checks. Commands join the live read.
      if (checking && !allowCachedTimeline) await checking;
      return thread;
    }
    let pending = this.loading.get(threadId);
    if (!pending) {
      pending = (async () => {
        const journal = await this.readThreadHistory(thread, preserveModel);
        if (!this.currentJournal(thread, journal)) return undefined;
        if (thread.loaded) return thread;
        thread.settleUnfinished(this.now());
        if (!thread.worktree?.removed) await this.readSelectedBinding(thread, true);
        if (!this.currentJournal(thread, journal)) return undefined;
        if (thread.executor === 'kimi' && !this.sessionInventory.checks.get(thread)?.confirmed) {
          const knownModel = this.preferredKimiModel(threadId, thread.executor) ?? thread.latestKimiJournalModel();
          if (knownModel) thread.model = knownModel;
        }
        // Place the chat before publishing what its history taught us. Otherwise the first
        // `thread.updated` briefly assigns a chat with a known cwd to "No project".
        if (thread.cwd) {
          this.placeByFolder(thread);
          this.settleLocalImageContext(threadId, thread);
        }
        else if (!this.workspaceKnown && thread.projectId === HOH_PROJECT_ID) {
          try {
            await this.ensureSessionResumed(threadId, preserveModel);
            const directory = await this.engine.request('session/working-directory/get', { sessionId: threadId });
            if (this.currentJournal(thread, journal)) this.setWorkspaceRoot(directory?.cwd);
          } catch { /* the placeholder stays */ }
        }
        if (!this.currentJournal(thread, journal)) return undefined;
        if (thread.loaded) return thread;
        thread.loaded = true;
        // Publish the journal-backed turn state and any generated title it supplied.
        this.changed(threadId);
        this.maybeGenerateAutomaticTitle(thread);
        return thread;
      })().finally(() => { if (this.loading.get(threadId) === pending) this.loading.delete(threadId); });
      this.loading.set(threadId, pending);
    }
    return pending;
  }

  private threadFor(sessionId: unknown): ThreadModel | undefined {
    if (typeof sessionId !== 'string' || !sessionId || this.deletedThreads.has(sessionId)) return undefined;
    // A notification comes from an already-open session, including one started elsewhere.
    this.resumedSessions.add(sessionId);
    let thread = this.threads.get(sessionId);
    if (!thread) {
      // A chat started elsewhere (another window, a schedule): it joins the list.
      thread = new ThreadModel({
        id: sessionId,
        title: this.titles.get(sessionId),
        createdAt: this.now(),
        model: this.model(),
        mode: 'confirm',
        executor: 'claude',
        bindingKnown: false,
        interactionMode: this.interactions.get(sessionId),
      });
      this.applyThreadMetadata(thread);
      thread.loaded = true;
      this.threads.set(sessionId, thread);
      const created = thread;
      const sessionRevision = this.nextSessionAccessRevision(sessionId);
      const modeGeneration = this.modeGenerations.get(sessionId) ?? 0;
      const processGeneration = this.accessProcessGeneration;
      const access = this.engine.request('hoh/executor/access/get', { executor: this.selectedExecutor, sessionId })
        .then(result => {
          if (processGeneration !== this.accessProcessGeneration) return;
          if (sessionRevision < (this.sessionAccessApplied.get(sessionId) ?? 0)) return;
          const own = result?.session;
          if ((this.modeGenerations.get(sessionId) ?? 0) !== modeGeneration) {
            // A newer launch owns the mode, but cannot change the conversation's immutable
            // executor binding. Keep that part of this successful answer.
            if (own && isHohExecutor(own.executor) && exactMode(own.runtimeMode)) {
              created.executor = own.executor; created.bindingKnown = true; created.builtin = false;
              this.updateModelFromBinding(created, own.model);
              this.sessionAccessApplied.set(sessionId, sessionRevision); this.sessionAccessKnown.add(sessionId); this.changed(sessionId);
            }
            return;
          }
          const mode = exactMode(own?.runningRuntimeMode) ?? exactMode(own?.runtimeMode);
          if (own?.builtin === true && own.executor == null && own.runtimeMode == null) {
            created.builtin = true;
            this.sessionAccessApplied.set(sessionId, sessionRevision); this.sessionAccessKnown.add(sessionId); this.modeRevision++; this.changed(sessionId); return;
          }
          if (!mode || !isHohExecutor(own?.executor)) throw new Error('Conversation access is unavailable.');
          created.executor = own.executor; created.mode = mode;
          created.bindingKnown = true;
          created.builtin = false;
          if (own.runningRuntimeMode != null) created.setRunningInteractionMode(own.runningRuntimeMode === 'plan' ? 'plan' : 'default');
          this.updateModelFromBinding(created, own.model);
          this.modeGenerations.set(sessionId, modeGeneration + 1);
          this.sessionAccessApplied.set(sessionId, sessionRevision); this.sessionAccessKnown.add(sessionId); this.modeRevision++; this.changed(sessionId);
        });
      // Retain the promise, including a failure, so sending cannot use a guessed mode.
      this.notificationAccess.set(sessionId, access);
      void access.then(() => {
        if (created.bindingKnown && created.executor === 'codex') this.maybeGenerateAutomaticTitle(created);
      }).catch(() => {});
      this.showProject();
    }
    return thread;
  }

  /** Record only a confirmed live launch; this also runs for chats not currently on screen. */
  private async rememberProjectTrust(thread: ThreadModel, revision: number) {
    try {
      const access = await this.engine.request('hoh/executor/access/get', { executor: 'claude', sessionId: thread.id });
      const flags = Array.isArray(access?.effective?.flags) ? access.effective.flags : [];
      const at = flags.indexOf('--setting-sources');
      const sources = at >= 0 && typeof flags[at + 1] === 'string' ? flags[at + 1].split(',') : [];
      if (access?.session?.executor !== 'claude' || !access?.session?.running || !['user', 'project', 'local'].every(source => sources.includes(source))) return;
      const directory = await this.engine.request('session/working-directory/get', { sessionId: thread.id });
      if (typeof directory?.cwd !== 'string' || !directory.cwd) return;
      const trust = await this.engine.request('hoh/executor/trust/get', { executor: 'claude', cwd: directory.cwd });
      if (this.stopped || this.projectTrustRevisions.get(thread.id) !== revision || !trust?.trusted || trust?.changed) return;
      this.threadMetadata.update(thread.id, { appliedProjectTrust: { cwd: directory.cwd, executor: 'claude' } });
    } catch { /* No proof or storage: the banner must not claim a saved launch. */ }
  }

  private onNotification(notification: EngineNotification, at = this.now(), replaying = false) {
    const params = notification.params ?? {};
    if (this.creatingEditBranches.has(params.sessionId)) return;
    const event = params.event;
    if (notification.method === 'session.event') {
      const seedEnd = this.threads.get(params.sessionId)?.sideChat?.seedEndSeq;
      if (seedEnd !== undefined && typeof event?.seq === 'number' && event.seq <= seedEnd) return;
    }
    const eventType = event?.type;
    if (notification.method === 'session.event' && eventType === 'plugin:hoh-window/chat-title') {
      const thread = this.threads.get(params.sessionId);
      if (thread) this.applyChatTitleEvent(thread, event);
      return;
    }
    if (!replaying && notification.method === 'session.event'
      && (eventType === 'plugin:external-harness/folder-trust-changed' || eventType === 'plugin:external-harness/launch')) {
      const thread = this.threadFor(params.sessionId);
      if (thread) {
        const revision = (this.projectTrustRevisions.get(thread.id) ?? 0) + 1;
        this.projectTrustRevisions.set(thread.id, revision);
        try { if (this.threadMetadata.get(thread.id).appliedProjectTrust) this.threadMetadata.update(thread.id, { appliedProjectTrust: null }); } catch { /* Storage is optional. */ }
        if (eventType === 'plugin:external-harness/launch') void this.rememberProjectTrust(thread, revision);
      }
    }
    if (!replaying && (notification.method === 'session.event' || notification.method === 'session.assistant-stream' || notification.method === 'session.status')) {
      const thread = this.threads.get(params.sessionId);
      if (thread && (!thread.loaded || this.kimiHistoryRecovery.has(thread))) {
        const journal = this.journalFor(thread);
        if (!journal.ready) {
          this.resumedSessions.add(thread.id);
          if (notification.method === 'session.status') {
            // Inventory access reads must not supersede new information from the running process.
            this.modeGenerations.set(thread.id, (this.modeGenerations.get(thread.id) ?? 0) + 1);
            void this.refreshThreadMode(thread);
          }
          if (notification.method === 'session.event' && Number.isSafeInteger(params.event?.seq)) {
            journal.watermarks.push({ index: journal.notifications.length, seq: params.event.seq });
          }
          journal.notifications.push({ notification, at });
          // A live completion can arrive before an unopened chat has loaded.
          // Its journal replay normally suppresses all speech, including live
          // notifications merged into the replay. Only surface this new end.
          const listener = this.voiceListener;
          if (listener && notification.method === 'session.event' && params.event?.type === 'turn/end'
              && this.sessionVisible(thread.id) && thread.archivedAt === null) {
            void this.replayJournal(thread, journal).then(() => {
              if (this.voiceListener === listener && this.currentJournal(thread, journal)) this.announceVoice(thread);
            }).catch(() => { /* Never announce a reply from an incomplete history. */ });
          }
          if (!journal.pending && !thread.loaded) {
            this.peeked.delete(thread.id);
            this.schedulePeekToday();
          }
          return;
        }
      }
    }
    switch (notification.method) {
      case 'session.event': {
        const thread = this.threadFor(params.sessionId);
        const previousTitleCompletion = thread?.latestTitleCompletionSeq;
        const previousTitleRoute = thread?.latestCodexTitleRouteSeq;
        const acceptEngineTitle = eventType === 'session/title' && this.autoTitlesEnabled && thread?.builtin
          && this.canApplyEngineTitle(thread);
        if (thread && this.applyThreadEvent(thread, params.event, acceptEngineTitle === true, true)) {
          if (params.event?.type === 'user/message' && typeof params.event.data?.id === 'string') {
            const id = params.event.data.id;
            if (this.sendAttempts.get(id)?.threadId === thread.id && thread.hasJournalMessage(id)) this.forgetSendAttempt(id);
          }
          if (acceptEngineTitle) this.save();
          if (eventType === 'turn/end') this.rememberConfirmedStop(thread);
          if (!replaying && !thread.loaded && !this.peeked.has(thread.id)) this.schedulePeekToday();
          this.changed(thread.id);
          if (eventType === 'turn/end') {
            const waiting = this.titleRequests.get(thread.id)?.waiting;
            if (waiting?.for === 'turn') waiting.wake();
          }
          if (!replaying && thread.latestTitleCompletionSeq !== previousTitleCompletion) {
            thread.lastLiveTitleCompletionAt = at;
            this.maybeGenerateAutomaticTitle(thread);
          }
        }
        if (!replaying && thread && thread.latestCodexTitleRouteSeq !== previousTitleRoute) {
          const waiting = this.titleRequests.get(thread.id)?.waiting;
          if (waiting?.for === 'route') waiting.wake();
          this.maybeGenerateAutomaticTitle(thread);
        }
        if (thread && params.event?.type === 'plugin:external-harness/launch') {
          const runningPlan = params.event?.data?.runtimeMode === 'plan';
          const mode = runningPlan ? 'confirm' : exactMode(params.event?.data?.runtimeMode);
          if (mode) {
            thread.setRunningInteractionMode(runningPlan || params.event?.data?.interactionMode === 'plan' ? 'plan' : 'default');
            thread.setRunning(true, at);
            this.sessionAccessKnown.add(thread.id);
            this.modeGenerations.set(thread.id, (this.modeGenerations.get(thread.id) ?? 0) + 1);
            thread.mode = mode;
            this.changed(thread.id);
            if (!thread.bindingKnown) void this.refreshThreadMode(thread);
          }
        }
        if (thread && params.event?.type === 'turn/start') void this.refreshThreadMode(thread);
        // The end of a turn reaches the thread list at once: the sidebar's "Working" must not wait for the next change.
        if (!replaying && thread && (eventType === 'turn/end' || eventType === 'plugin:external-harness/kimi-inbox-cancelled')) this.flush();
        if (!replaying && thread && eventType === 'turn/end') {
          this.checkSessionDurability(thread);
          this.announceVoice(thread);
        }
        if (thread && params.event?.type === 'working-directory/change') {
          this.placeByFolder(thread);
          if (thread.cwd) this.settleLocalImageContext(thread.id, thread);
        }
        return;
      }
      case 'session.assistant-stream': {
        const thread = this.threadFor(params.sessionId);
        const change = thread?.applyStreamFrame(params.frame ?? {}, at);
        if (thread && change) {
          if (thread.loaded && typeof change !== 'boolean') this.streamChanged(thread, change);
          else this.changed(thread.id);
        }
        if (thread && params.frame?.type === 'gap') {
          const journal = this.journalFor(thread);
          void this.replayJournal(thread, journal).then(() => {
            this.changed(thread.id);
            this.scheduleGapRecovery(thread);
          }, () => this.scheduleGapRecovery(thread));
        }
        return;
      }
      case 'session.status': {
        const thread = this.threadFor(params.sessionId);
        if (thread?.setRunning(params.status === 'running', at)) {
          if (params.status !== 'running') this.rememberConfirmedStop(thread);
          this.changed(thread.id);
          if (!replaying && params.status !== 'running') this.flush();
        }
        if (!replaying && thread && params.status === 'idle') {
          this.checkSessionDurability(thread);
          this.offerDelegatedWake(thread, true);
        }
        if (thread && !replaying) void this.refreshThreadMode(thread);
        return;
      }
      case 'approval.pending': {
        const thread = this.threadFor(params.sessionId);
        if (!thread) return;
        const journal = this.pendingJournal(thread);
        if (thread.approvalPending(params, at, journal !== undefined)) {
          journal?.notifications.push({ requestId: params.approvalId });
          this.changed(thread.id);
          if (!replaying) this.announceVoice(thread);
        }
        return;
      }
      case 'approval.resolved':
        this.sessionInventory.restoringApprovals?.add(params.approvalId);
        for (const thread of this.threads.values()) if (thread.approvalResolved(params, at)) this.changed(thread.id);
        return;
      case 'user-question.cancelled': {
        this.questions.delete(params.requestId);
        this.questionGenerations.delete(params.requestId);
        for (const thread of this.threads.values()) if (thread.questionClosed(params.requestId, null, at)) this.changed(thread.id);
        return;
      }
      default: return;
    }
  }

  private checkSessionDurability(thread: ThreadModel, delayMs = 0) {
    const sessionId = thread.id;
    if (this.stopped || this.threads.get(sessionId) !== thread) return;
    const previous = this.durabilityChecks.get(sessionId);
    if (previous?.timer) clearTimeout(previous.timer);
    const check = previous?.thread === thread ? previous : { thread, inFlight: false, timer: undefined, tail: undefined };
    this.durabilityChecks.set(sessionId, check);
    if (check.inFlight) return;
    const current = () => !this.stopped && this.threads.get(sessionId) === thread
      && this.durabilityChecks.get(sessionId) === check;
    check.timer = setTimeout(() => {
      check.timer = undefined;
      if (!current()) return;
      check.inFlight = true;
      void this.engine.request('session/wait', { sessionId }).then(() => {
        if (!current()) return;
        if (thread.updatePersistenceWarning('saved', this.now(), check.tail)) {
          this.changed(sessionId);
          try { this.threadMetadata.update(sessionId, { durabilityWarning: null }); } catch { /* The session journal is the source of truth after this acknowledgement. */ }
        }
        this.durabilityChecks.delete(sessionId);
      }, error => {
        if (!current()) return;
        const failure = hostFailure(error);
        if (failure.code !== 'session-not-durable') {
          this.durabilityChecks.delete(sessionId);
          return;
        }
        if (failure.fromSeq !== undefined && failure.throughSeq !== undefined) {
          check.tail = { fromSeq: failure.fromSeq, throughSeq: failure.throughSeq };
        }
        if (thread.updatePersistenceWarning('unsaved', this.now(), check.tail)) {
          this.changed(sessionId);
          if (check.tail) {
            try { this.threadMetadata.update(sessionId, { durabilityWarning: { state: 'unsaved', ...check.tail } }); } catch { /* Do not hide the warning when local metadata storage is unavailable. */ }
          }
        }
        check.inFlight = false;
        this.checkSessionDurability(thread, this.durabilityRetryMs);
      });
    }, delayMs);
    if (typeof check.timer === 'object' && 'unref' in check.timer) check.timer.unref();
  }

  private cancelDurabilityChecks() {
    for (const check of this.durabilityChecks.values()) if (check.timer) clearTimeout(check.timer);
    this.durabilityChecks.clear();
  }

  private onQuestion(question: EngineQuestion) {
    const previousGeneration = this.questionGenerations.get(question.requestId);
    if (question.generation !== undefined && previousGeneration !== undefined && question.generation < previousGeneration) return;
    if (question.generation !== undefined) this.questionGenerations.set(question.requestId, question.generation);
    const previous = this.questions.get(question.requestId);
    if (question.generation !== undefined && previous?.generation === question.generation && previous.sessionId === question.sessionId) return;
    this.questions.set(question.requestId, question);
    const thread = this.threadFor(question.sessionId);
    if (!thread) return;
    const journal = this.pendingJournal(thread);
    if (thread.questionAsked(question, this.now(), journal !== undefined)) {
      journal?.notifications.push({ requestId: question.requestId });
      this.changed(thread.id);
      this.announceVoice(thread);
    }
    if (question.generation === undefined || question.questions.some(item => item.intent)) return;
    // Older engines still serve text questions and simply lack this request.
    void this.engine.request('session/question/attachments/status', {
      sessionId: question.sessionId, requestId: question.requestId,
    }).then(result => {
      if (result?.supported !== true || this.stopped || this.questions.get(question.requestId) !== question) return;
      this.questionsWithAttachments.add(question);
      this.changed(thread.id);
    }, () => {});
  }

  /** The engine process ended: no turn of it is still running. */
  private onEngineLost() {
    this.engineReconnecting = true;
    this.terminals?.reset();
    for (const id of this.promptSuggestionWatches.keys()) this.refreshPromptSuggestion(id);
    this.resetSessionInventory();
    for (const executor of HOH_EXECUTORS) {
      this.discoveryGeneration[executor]++;
      delete this.discoveryInFlight[executor];
      this.discoveryFailures[executor] = 'The engine disconnected. Reconnect to check this provider.';
    }
    this.accessGeneration++;
    this.accessProcessGeneration++;
    this.latestSessionListGeneration = 0;
    for (const request of this.titleRequests.values()) request.waiting?.wake();
    this.resumedSessions.clear();
    this.resumingSessions.clear();
    this.loading.clear();
    this.cancelDurabilityChecks();
    for (const question of this.questions.values()) {
      const thread = this.threads.get(question.sessionId);
      if (thread?.pendingRequest(question.requestId)
        && thread.questionClosed(question.requestId, null, this.now())) this.changed(thread.id);
    }
    this.questions.clear();
    this.questionGenerations.clear();
    this.notificationAccess.clear();
    this.sessionAccessKnown.clear();
    this.mode = null;
    this.accessError = 'Executor access mode is unknown while the engine is unavailable.';
    // Fail closed immediately: T3 must stop showing or sending a stale mode while the
    // replacement engine has not answered access/get yet.
    this.configChanged();
    for (const thread of this.threads.values()) {
      thread.clearDelegatedWakes();
      if (thread.cancelEngineRequests(this.now())) this.changed(thread.id);
      if (thread.updatePersistenceWarning('interrupted', this.now())) {
        this.changed(thread.id);
        const warning = readDurabilityWarning(this.threadMetadata.get(thread.id).durabilityWarning);
        if (warning) {
          try { this.threadMetadata.update(thread.id, { durabilityWarning: { ...warning, state: 'interrupted' } }); } catch { /* The in-memory notice remains authoritative for this window. */ }
        }
      }
      thread.savedChatTitleSeq = -1;
      if (thread.loaded && thread.executor === 'kimi') this.kimiHistoryRecovery.add(thread);
      if (thread.loaded && !thread.builtin) {
        const queued = thread.queuedMessageIds().filter(id => thread.executor !== 'kimi' || thread.hasJournalQueuedMessage(id));
        if (queued.length) this.reconnectingQueues.set(thread, new Set([...(this.reconnectingQueues.get(thread) ?? []), ...queued]));
      }
      const hadBinding = thread.bindingKnown || thread.builtin;
      thread.clearBinding();
      const hadNativeTasks = thread.clearClaudeSubagentTasks();
      const discarded = thread.executor === 'kimi' && thread.discardLostKimiPrompts();
      if (discarded || thread.running || thread.activeRunId()) {
        thread.engineRunning = false;
        thread.running = false;
        thread.setRunningInteractionMode(null);
        thread.settleUnfinished(this.now());
        this.changed(thread.id);
      } else if (hadBinding || hadNativeTasks) this.changed(thread.id);
    }
  }

  // ---- change delivery ----

  private homeChanged() {
    if (this.stopped) return;
    this.homeDirty = true;
    this.scheduleFlush();
  }

  private scheduleFlush() {
    if (this.flushTimer) return;
    this.flushTimer = setTimeout(() => this.flush(), this.throttleMs);
    // Node's test host should not stay alive solely for a deferred UI notification.
    (this.flushTimer as any).unref?.();
  }

  private changed(threadId: string) {
    if (this.stopped) return;
    const thread = this.threads.get(threadId);
    if (thread) this.threadSequences.set(thread, ++threadSequence);
    this.dirty.add(threadId);
    this.streamChanges.delete(threadId);
    this.homeChanged();
  }

  private streamChanged(thread: ThreadModel, item: Item) {
    if (this.stopped) return;
    const from = this.projectionSequence(thread);
    const sequence = ++threadSequence;
    this.threadSequences.set(thread, sequence);
    // A queued structural change will deliver a full snapshot with the latest text.
    if (this.dirty.has(thread.id)) return;
    let change = this.streamChanges.get(thread.id);
    if (!change) this.streamChanges.set(thread.id, change = { from, items: new Map() });
    change.items.set(item.id, { item, sequence });
    this.scheduleFlush();
  }

  private sessionVisible(threadId: string) {
    // Once archive metadata is known, executor access does not gate visibility or Stop.
    return !this.deferredSessionCache && this.threads.has(threadId);
  }

  private offerDelegatedWake(thread: ThreadModel, idleAnnounced = false) {
    const inFlight = this.delegatedWakesInFlight.get(thread);
    if (inFlight) { inFlight.idleAnnounced ||= idleAnnounced; return; }
    const ready = () => !this.stopped && !this.engineReconnecting && this.threads.get(thread.id) === thread
      && !this.deletingThreads.has(thread.id) && thread.archivedAt === null && thread.bindingKnown
      && !thread.builtin && thread.executor === 'codex' && !!thread.cwd && this.resumedSessions.has(thread.id)
      && !thread.hasPendingStopRequest() && !this.cancelInFlight.has(thread.id);
    const availableWake = () => {
      if (!ready()) return undefined;
      const active = thread.activeNativeSteeringTarget();
      const idle = !thread.engineRunning && !thread.running && !thread.activeRunId();
      return active || idle ? thread.pendingDelegatedWake(active) : undefined;
    };
    const wake = availableWake();
    if (!wake) return;
    const generation = this.accessProcessGeneration;
    const state = { idleAnnounced: false };
    this.delegatedWakesInFlight.set(thread, state);
    const isSameWake = (next: ReturnType<typeof availableWake>) => next?.childSessionId === wake.childSessionId
      && next.childTurnEndSeq === wake.childTurnEndSeq && next.targetMessageId === wake.targetMessageId;
    void Promise.resolve().then(async () => {
      if (generation !== this.accessProcessGeneration || !isSameWake(availableWake())) return;
      try {
        const result: SessionDelegatedCompletionWakeResult = await this.engine.request('session/delegated-completion/wake', {
          sessionId: thread.id, ...wake,
        });
        if (generation !== this.accessProcessGeneration) return;
        if (['queued', 'steered', 'disposed', 'unconfirmed'].includes(result.status)) {
          thread.finishDelegatedWake(wake.childSessionId, wake.childTurnEndSeq);
        } else if (result.status === 'idle-only') {
          thread.deferDelegatedWakeToIdle(wake.childSessionId, wake.childTurnEndSeq);
        }
        // A busy native agent defers the same key until its next state change.
      } catch {
        // The journal can still confirm a lost receipt. A later idle event offers
        // the same child and terminal sequence if the admission was never visible.
      }
    }).finally(() => {
      this.delegatedWakesInFlight.delete(thread);
      if (generation !== this.accessProcessGeneration) return;
      const next = availableWake();
      if (next && (state.idleAnnounced || !isSameWake(next))) this.changed(thread.id);
    });
  }

  private promptSuggestionTarget(thread: ThreadModel) {
    const enabled = this.localSettings?.windowPreferences().promptSuggestionsEnabled ?? this.settingsOverrides.promptSuggestionsEnabled;
    return !this.stopped && !this.engineReconnecting && this.threads.get(thread.id) === thread
      && !this.deletingThreads.has(thread.id) && enabled === true
      ? thread.promptSuggestionTarget() : undefined;
  }

  private refreshPromptSuggestion(threadId: string) {
    const watch = this.promptSuggestionWatches.get(threadId);
    if (!watch) return;
    const publish = (value: PromptSuggestion | null) => {
      if (watch.value === value) return;
      watch.value = value;
      for (const sink of watch.sinks) sink.emit(value);
    };
    const thread = this.threads.get(threadId);
    const target = thread && this.promptSuggestionTarget(thread);
    if (!thread || !target) { publish(null); return; }
    const generation = this.accessProcessGeneration;
    const known = this.promptSuggestionSamples.get(thread);
    if (known?.turnEndSeq === target.turnEndSeq && known.generation === generation) {
      publish(known.value);
      return;
    }
    const sample: PromptSuggestionSample = { ...target, generation, value: null };
    this.promptSuggestionSamples.set(thread, sample);
    publish(null);
    const current = () => generation === this.accessProcessGeneration
      && this.promptSuggestionSamples.get(thread) === sample
      && this.promptSuggestionTarget(thread)?.turnEndSeq === sample.turnEndSeq;
    void Promise.resolve().then(async () => {
      if (!current() || !this.promptSuggestionWatches.has(threadId)) {
        if (this.promptSuggestionSamples.get(thread) === sample) this.promptSuggestionSamples.delete(thread);
        return;
      }
      try {
        const reply: ExecutorPromptSuggestionResult = await this.engine.request('hoh/executor/prompt-suggestion', {
          sessionId: threadId, turnEndSeq: sample.turnEndSeq,
        });
        if (!current()) return;
        if (typeof reply.text === 'string' && reply.text.trim()) {
          sample.value = { runId: sample.runId, text: reply.text };
          this.refreshPromptSuggestion(threadId);
        }
      } catch { /* Older engines can leave the composer at its default placeholder. */ }
    });
  }

  /** Send every pending change now (tests call it; the timer calls it otherwise). */
  flush() {
    if (this.flushTimer) clearTimeout(this.flushTimer);
    this.flushTimer = undefined;
    const ids = [...this.dirty]; this.dirty.clear();
    let dispositionChanged = false;
    for (const id of ids) {
      const thread = this.threads.get(id);
      if (!thread) continue;
      if (thread.loaded || this.peeked.has(id)) thread.homeProjectStats = thread.projectStats();
      if (this.syncHomeDisposition(thread)) dispositionChanged = true;
    }
    if (ids.length || dispositionChanged || this.inventorySavePending) this.save();
    this.inventorySavePending = false;
    if (this.homeDirty) { this.homeDirty = false; this.homeVersion++; for (const listener of this.homeListeners) listener(); }
    for (const id of ids) {
      const thread = this.threads.get(id);
      this.refreshPromptSuggestion(id);
      if (!thread || !this.sessionVisible(id)) continue;
      this.sequence++;
      if (this.shellSinks.size) {
        const update = { kind: 'thread.updated', sequence: this.sequence, location: thread.archivedAt === null ? 'active' : 'archive', thread: thread.shell() };
        for (const sink of this.shellSinks) sink.emit(update);
      }
      this.publishThread(thread);
      this.offerDelegatedWake(thread);
      for (const child of thread.observedNativeSubagentTimelines()) this.publishThread(child);
    }
    for (const [id, change] of this.streamChanges) {
      const thread = this.threads.get(id);
      if (thread) this.publishThread(thread, change);
    }
    this.streamChanges.clear();
  }

  private projectionSequence(thread: ThreadModel | NativeSubagentTimeline) {
    // A provisional snapshot can paint but cannot serve as a resume baseline.
    if (!thread.loaded) return 0;
    if (!(thread instanceof ThreadModel)) {
      const revision = thread.revision();
      const previous = this.nativeSubagentSequences.get(thread);
      if (previous?.revision === revision) return previous.sequence;
      const sequence = ++threadSequence;
      this.nativeSubagentSequences.set(thread, { revision, sequence });
      return sequence;
    }
    const existing = this.threadSequences.get(thread);
    if (existing !== undefined) return existing;
    const sequence = ++threadSequence;
    this.threadSequences.set(thread, sequence);
    return sequence;
  }

  private threadSnapshot(thread: ThreadModel | NativeSubagentTimeline, snapshotSequence = this.projectionSequence(thread), bounded = false) {
    if (!bounded || !thread.loaded) return { kind: 'snapshot', snapshotSequence, projection: thread.projection() };
    const window = thread.timelineSnapshot(TIMELINE_ROWS, this.timelineStarts.get(thread));
    if (window.historyCursor !== null) this.timelineStarts.set(thread, Number(window.historyCursor));
    return { kind: 'snapshot', snapshotSequence, ...window };
  }

  private async uploadCodexFeedback(input: { threadId?: unknown; reason?: unknown } | undefined) {
    const threadId = typeof input?.threadId === 'string' ? input.threadId : '';
    try {
      await this.start();
      const thread = this.threads.get(threadId);
      const current = () => thread && this.threads.get(threadId) === thread && !this.deletingThreads.has(threadId);
      if (!thread || !current() || thread.archivedAt !== null || isNativeSubagentThreadId(threadId)) {
        throw new Error('This chat is unavailable for feedback.');
      }
      const journal = this.journalFor(thread);
      if (!journal.ready) await this.replayJournal(thread, journal);
      const nativeSessionId = thread.codexFeedbackSessionId();
      if (!this.currentJournal(thread, journal) || !current() || thread.archivedAt !== null || !nativeSessionId) {
        throw new Error('Send a message in this Codex chat before submitting feedback.');
      }
      if (input?.reason !== undefined && typeof input.reason !== 'string') throw new Error('Invalid feedback comment.');
      const reason = input?.reason?.trim();
      const result = await this.engine.request('hoh/executor/feedback/upload', {
        sessionId: threadId, nativeSessionId, ...(reason ? { reason } : {}),
      });
      if (typeof result?.feedbackId !== 'string' || !result.feedbackId.trim()) throw new Error('Codex returned no feedback ID.');
      return { feedbackId: result.feedbackId };
    } catch (error) {
      throw new RpcFailure({
        _tag: 'ProviderUploadFeedbackError', threadId,
        cause: { name: 'AtelierFeedbackError', message: errorText(error) },
      });
    }
  }

  private async readNativeSubagent(threadId: string): Promise<NativeSubagentTimeline | undefined> {
    const route = nativeSubagentRoute(threadId);
    if (!route) return;
    const { parentId, agentId } = route;
    if (!this.threads.has(parentId) && !this.sessionsKnown) await this.sessionRetryInFlight.get(this.sessionInventoryGeneration);
    const parent = this.threads.get(parentId);
    if (!parent || this.deletingThreads.has(parentId)) return;
    // Inspect the persisted conversation without asking the provider to resume it.
    if (!parent.loaded) {
      const journal = this.journalFor(parent);
      if (!journal.ready) await this.replayJournal(parent, journal);
      if (!this.currentJournal(parent, journal)) return;
    }
    if (this.deletingThreads.has(parentId) || this.threads.get(parentId) !== parent) return;
    return parent.nativeSubagentTimeline(agentId);
  }

  /** Paint a bounded cold-start tail while the authoritative ordered replay continues in the background. */
  private provisionalTail(thread: ThreadModel, sink: StreamSink, isOpen: () => boolean) {
    const generation = this.accessProcessGeneration;
    const isCurrent = () => !this.stopped && generation === this.accessProcessGeneration
      && this.threads.get(thread.id) === thread && !thread.loaded;
    let pending = this.provisionalTailReads.get(thread);
    if (!pending) {
      pending = (async () => {
        const page = await this.engine.request('session/events', { sessionId: thread.id, limit: PAGE, tail: true });
        if (!isCurrent()) return null;
        if (!Array.isArray(page?.events)) throw new Error('Invalid conversation history.');
        // A short transcript fits in one normal page, so an extra preview read would not save a replay round trip.
        if (page.events.length < PAGE) return null;
        const preview = new ThreadModel({
          id: thread.id, title: thread.title, createdAt: thread.createdAt, updatedAt: thread.updatedAt,
          model: thread.model, mode: thread.mode, executor: thread.executor,
          bindingKnown: thread.bindingKnown, interactionMode: thread.interactionMode, projectId: thread.projectId,
        });
        if (!thread.hasConfirmedModel) preview.setDisplayModel(thread.model);
        let previous = -1;
        for (const event of page.events) {
          if (!Number.isSafeInteger(event?.seq) || event.seq <= previous) throw new Error('Conversation history did not advance.');
          previous = event.seq;
          this.applyThreadEvent(preview, event, false);
        }
        preview.loaded = true;
        return preview;
      })().finally(() => {
        if (this.provisionalTailReads.get(thread) === pending) this.provisionalTailReads.delete(thread);
      });
      this.provisionalTailReads.set(thread, pending);
    }
    void pending.then(preview => {
      if (preview && isOpen() && isCurrent()) sink.emit(this.threadSnapshot(preview, 0, true));
    }).catch(() => { /* The full ordered replay reports its own failure and retry path. */ });
  }

  /** The local HTTP endpoints used by T3 to open and extend its visible timeline. */
  async readTimeline(threadId: string, beforeOrdinal?: number, throughEntryId?: string, view?: string) {
    await this.start();
    const cached = this.threads.get(threadId);
    const thread = isNativeSubagentThreadId(threadId)
      ? await this.readNativeSubagent(threadId)
      : beforeOrdinal !== undefined && cached?.loaded && !this.kimiHistoryRecovery.has(cached)
        ? cached : await this.loaded(threadId, false, true);
    if (!thread) return undefined;
    if (beforeOrdinal === undefined) {
      const { kind: _kind, ...snapshot } = this.threadSnapshot(thread, this.projectionSequence(thread), true);
      return snapshot;
    }
    const itemsForView = (items: ReturnType<ThreadModel['earlierTimeline']>['items']) => view === 'conversation'
      ? items.filter(row => row.item.type === 'user_message' || row.item.type === 'assistant_message' || row.item.type === 'proposed_plan')
      : items;
    if (throughEntryId !== undefined) {
      const rows = thread.projection().visibleTurnItems;
      // Addressed navigation is a side window. It must not move timelineStarts:
      // that cursor belongs to the contiguous window at the live end.
      let byTarget = this.addressedHistoryCursors.get(thread);
      if (!byTarget) this.addressedHistoryCursors.set(thread, byTarget = new Map());
      let cursors = byTarget.get(throughEntryId);
      if (!cursors) byTarget.set(throughEntryId, cursors = new Set());
      const pagingWindow = beforeOrdinal !== undefined && cursors.has(beforeOrdinal);
      const target = pagingWindow
        ? rows.findIndex(row => row.item.ordinal >= beforeOrdinal)
        : rows.findIndex(row => row.item.id === throughEntryId || row.item.messageId === throughEntryId || row.sourceItemId === throughEntryId);
      if (target < 0) return {
        snapshotSequence: this.projectionSequence(thread), items: [], nextCursor: null,
        hasMoreHistory: false, addressedFound: false,
      };
      const end = pagingWindow ? target : addressedTurnEnd(rows, target);
      let start = Math.max(0, end - EARLIER_TIMELINE_ROWS);
      while (start > 0 && end - start < EARLIER_TIMELINE_ROWS * 2 && rows[start]!.item.type !== 'user_message') start--;
      const items = rows.slice(start, end);
      const first = items[0]?.item.ordinal;
      if (start > 0 && first !== undefined) cursors.add(first);
      return {
        snapshotSequence: this.projectionSequence(thread), items: itemsForView(items),
        nextCursor: start > 0 && first !== undefined ? String(first) : null,
        hasMoreHistory: start > 0, addressedFound: true,
      };
    }
    const page = thread.earlierTimeline(beforeOrdinal, EARLIER_TIMELINE_ROWS);
    const first = page.items[0]?.item.ordinal;
    if (first !== undefined) this.timelineStarts.set(thread, Math.min(this.timelineStarts.get(thread) ?? beforeOrdinal, first));
    return { snapshotSequence: this.projectionSequence(thread), ...page, items: itemsForView(page.items) };
  }

  private async findInChat(payload: FindInput & { threadId: string }, onProgress?: (result: FindResult) => void, signal?: AbortSignal) {
    try {
      await this.start();
      signal?.throwIfAborted();
      const readThread = isNativeSubagentThreadId(payload.threadId)
        ? this.readNativeSubagent(payload.threadId) : this.loaded(payload.threadId, false, true);
      const [thread, search] = await Promise.all([readThread, loadThreadSearch()]);
      signal?.throwIfAborted();
      const owner = thread instanceof ThreadModel ? thread : thread?.parent;
      if (!thread || !owner || this.threads.get(owner.id) !== owner || this.deletingThreads.has(owner.id)) {
        throw new Error('This chat does not exist.');
      }
      const cwd = owner.cwd ?? this.folders.get(owner.projectId)?.workspaceRoot ?? this.workspaceRoot;
      return await search.findInThread(thread.searchableTimeline(), cwd, this.projectionSequence(thread), payload, onProgress, signal);
    } catch (error) {
      throw new RpcFailure({ _tag: 'OrchestrationV2SearchThreadError', cause: { name: 'Error', message: errorText(error) } });
    }
  }

  private async *searchSources(projects?: ReadonlySet<string>, signal?: AbortSignal) {
    const threads = [...this.threads.values()].filter(thread => this.sessionVisible(thread.id) && !thread.sideChat && thread.archivedAt === null)
      .sort((left, right) => right.updatedAt - left.updatedAt);
    let read = 0;
    let failure: unknown;
    for (let index = 0; index < threads.length && !this.stopped; index += 3) {
      signal?.throwIfAborted();
      // Reuse pending journal reads. Today's Home and future searches can use the same pages,
      // and opening a hit is the only action that resumes its native session.
      const batch = threads.slice(index, index + 3);
      await Promise.all(batch.map(async thread => {
        signal?.throwIfAborted();
        if (thread.loaded || this.deletingThreads.has(thread.id)) return;
        const journal = this.journalFor(thread);
        if (!journal.ready) await this.replayJournal(thread, journal).catch(error => { failure = error; });
      }));
      signal?.throwIfAborted();
      for (const thread of batch) {
        signal?.throwIfAborted();
        if (this.threads.get(thread.id) !== thread || this.deletingThreads.has(thread.id) || thread.archivedAt !== null) continue;
        if (!thread.loaded && !this.journals.get(thread)?.ready) continue;
        read++;
        const projectId = thread.cwd ? this.folderAt(thread.cwd)?.id ?? thread.projectId : thread.projectId;
        if (projects && !projects.has(projectId)) continue;
        yield {
          threadId: thread.id, projectId, messages: thread.searchableMessages(),
          subject: { title: thread.titleText(), activityAt: thread.latestUserActivity(), opens: thread.organization.opens },
        };
      }
    }
    if (failure !== undefined && read === 0) throw failure;
  }

  private async searchChats(payload: Record<string, any>, signal?: AbortSignal) {
    const query = typeof payload.query === 'string' ? payload.query.trim().slice(0, 200) : '';
    if (payload.titlesOnly === true || query.length < 2) return { matches: [] };
    if (payload.cursor === null) return { matches: [], scannedMessages: 0, scannedChars: 0, hasMore: false, cursor: null };
    try {
      const search = await loadThreadSearch();
      signal?.throwIfAborted();
      if (!search.hasMessageSearchTerms(query)) return { matches: [] };
      await this.start();
      signal?.throwIfAborted();
      const limit = Number.isInteger(payload.limit) ? Math.min(50, Math.max(1, payload.limit)) : 50;
      const projects = Array.isArray(payload.projectIds) ? new Set<string>(payload.projectIds) : undefined;
      const result = await search.searchThreadMessages(
        this.searchSources(projects, signal), query, limit, this.now(),
        typeof payload.cursor === 'string' ? payload.cursor : undefined, signal,
      );
      return {
        ...result,
        matches: result.matches.filter(hit => this.threads.get(hit.threadId)?.archivedAt === null && !this.deletingThreads.has(hit.threadId)),
      };
    } catch (error) {
      throw new RpcFailure({ _tag: 'OrchestrationSearchThreadsError', message: 'Could not search chats.', cause: { name: 'Error', message: errorText(error) } });
    }
  }

  private publishThread(thread: ThreadModel | NativeSubagentTimeline, change?: StreamChange) {
    const sinks = this.threadSinks.get(thread.id);
    if (!sinks?.size) return;
    const sequence = this.projectionSequence(thread);
    let snapshot: ReturnType<HohHost['threadSnapshot']> | undefined;
    let boundedSnapshot: ReturnType<HohHost['threadSnapshot']> | undefined;
    let updates: unknown[] | undefined;
    for (const sink of sinks) {
      const before = this.sinkSequences.get(sink);
      if (before === undefined || (sequence !== 0 && before === sequence)) continue;
      if (change && before === change.from) {
        updates ??= [...change.items.values()].sort((a, b) => a.sequence - b.sequence).map(({ item, sequence }) => ({
          kind: 'event', sequence, event: {
            type: 'turn-item.updated', id: 'stream-' + sequence, threadId: thread.id,
            occurredAt: item.updatedAt, payload: { ...item },
          },
        }));
        sink.emit(...updates);
      } else if (this.boundedSinks.has(sink)) {
        sink.emit(boundedSnapshot ??= this.threadSnapshot(thread, sequence, true));
      } else {
        sink.emit(snapshot ??= this.threadSnapshot(thread, sequence));
      }
      this.sinkSequences.set(sink, sequence);
    }
  }

  private config(lan = false) {
    const localExecutor = this.defaultExecutor();
    const defaultExecutor = lan && isFullAccessExecutor(localExecutor)
      ? HOH_EXECUTORS.find(executor => !isFullAccessExecutor(executor) && this.readyProvider(executor)) ?? 'codex'
      : localExecutor;
    const bindings = lan ? undefined : this.localSettings?.keybindingState();
    const config = serverConfig({
      cwd: this.workspaceRoot,
      localWorktrees: this.supportsWorktrees(),
      localGitWrite: this.supportsGitWrite(),
      localPullRequestLinks: this.supportsPullRequestLinks(),
      localProjectIcons: this.supportsProjectIcons(),
      newProjectsRoot: lan ? undefined : this.newProjectsRoot,
      platform: this.platform,
      availableEditors: lan ? [] : this.availableEditors,
      claudeDiscovery: this.discoveries.claude,
      codexDiscovery: this.discoveries.codex,
      fullAccessDiscovery: this.discoveries,
      discoveryFailures: this.discoveryFailures,
      checkedAt: this.checkedAt,
      defaultMode: lan ? 'confirm' : this.defaultMode,
      defaultInstanceId: instanceOf(defaultExecutor),
      defaultModel: this.model(defaultExecutor),
      accessKnown: this.mode !== null,
      settingsOverrides: lan ? undefined : this.settingsOverrides,
      windowPreferences: lan ? undefined : this.localSettings?.windowPreferences(),
      keybindings: bindings?.keybindings,
      keybindingsConfigPath: bindings?.path,
      issues: bindings?.issues,
      sessionDiagnostics: lan ? [] : this.sessionDiagnostics,
      ...(!lan && this.sessionListFailure ? { sessionListFailure: this.sessionListFailure } : {}),
      now: this.iso(),
    });
    if (!lan) return config;
    return {
      ...config, environment: lanDescriptor(config.environment),
      providers: config.providers.map(provider => ({
        ...provider, slashCommands: [], skills: [], supportsFreshContext: false,
        supportedRuntimeModes: provider.supportedRuntimeModes.filter(mode => mode === 'approval-required'),
      })),
    };
  }

  private settings() {
    const defaultExecutor = this.defaultExecutor();
    return serverSettings(
      this.model(defaultExecutor),
      this.defaultMode,
      this.settingsOverrides,
      instanceOf(defaultExecutor),
      this.mode !== null,
      this.localSettings?.windowPreferences(),
    );
  }

  private readyProvider(executor: HohExecutor): boolean {
    return this.provider(executor).availability === 'available';
  }

  /** Use an available agent on a genuinely empty profile until the person has chosen a default. */
  private defaultExecutor(): HohExecutor {
    if (!this.sessionsKnown || this.threads.size !== 0 || this.providerSelectionExplicit
      || this.provider(this.selectedExecutor).status === 'ready') return this.selectedExecutor;
    return HOH_EXECUTORS.find(executor => this.provider(executor).status === 'ready')
      ?? HOH_EXECUTORS.find(executor => this.readyProvider(executor)) ?? this.selectedExecutor;
  }

  private requireReadyProviderForNewChat(): void {
    // Bootstrap and the provider settings refresh own discovery. A send must not refresh cached
    // Codex policy here: the permission check uses that policy even if a fresh probe fails.
    if (!HOH_EXECUTORS.some(executor => this.readyProvider(executor))) {
      throw new Error('No ready agent is available. Open Settings → Providers to configure an agent.');
    }
  }

  private configChanged() {
    this.pluginCreatorChanged();
    for (const sink of this.configSinks) sink.emit({ version: 1, type: 'snapshot', config: this.config() });
  }

  private emitKeybindings({ keybindings, issues }: ReturnType<NonNullable<HohHost['localSettings']>['keybindingState']>) {
    for (const sink of this.configSinks) {
      sink.emit({ version: 1, type: 'keybindingsUpdated', payload: { keybindings, issues } });
    }
  }

  private async editKeybinding(payload: unknown, operation: 'upsertKeybinding' | 'removeKeybinding') {
    await this.start();
    const previousPath = this.localSettings?.keybindingState().path;
    try {
      if (!this.localSettings) throw new Error('Local preferences storage is unavailable.');
      const result = await this.localSettings[operation](payload);
      const state = this.localSettings.keybindingState();
      if (state.path !== previousPath) this.configChanged();
      this.emitKeybindings(state);
      return result;
    } catch (error) {
      throw new RpcFailure({
        _tag: 'KeybindingsConfigParseError',
        configPath: previousPath ?? KEYBINDINGS_LOCATION,
        detail: englishError(error, 'Could not change this shortcut.'),
      });
    }
  }

  private async openKeybindingsInEditor(input: LaunchEditorInput) {
    if (!this.engine.keybindingsDisk || !this.localSettings || input.cwd !== this.localSettings.keybindingState().path) return false;
    await this.localSettings.prepareKeybindingsFile();
    await this.engine.keybindingsDisk.open(input.editor);
    return true;
  }

  private lifecycleWelcome(bootstrapStatus: 'pending' | 'complete') {
    const config = this.config();
    return { version: 1, sequence: 0, type: 'welcome', payload: { environment: config.environment, cwd: this.workspaceRoot, projectName: 'HoH', bootstrapStatus } };
  }

  private shellSnapshot() {
    const threads = [...this.threads.values()].filter(thread => this.sessionVisible(thread.id)).sort((a, b) => b.updatedAt - a.updatedAt);
    return {
      kind: 'snapshot',
      snapshot: {
        schemaVersion: 1,
        snapshotSequence: this.sequence,
        projects: [...(this.projectShown ? [hohProject(this.workspaceRoot, this.startedAt)] : []), ...[...this.folders.values()].map(folderProject)],
        threads: threads.filter(thread => thread.archivedAt === null).map(thread => thread.shell()),
        archivedThreads: threads.filter(thread => thread.archivedAt !== null).map(thread => thread.shell()),
      },
    };
  }

  // ---- engine actions ----

  private supportsWorktrees() {
    return !!this.engine.projectWorktree && (this.platform?.os === 'linux' || this.platform?.os === 'darwin');
  }

  supportsGitWrite() {
    return !!this.engine.projectGitWrite && (this.platform?.os === 'linux' || this.platform?.os === 'darwin');
  }

  private supportsPullRequestLinks() {
    return !!this.engine.projectGit && (this.platform?.os === 'linux' || this.platform?.os === 'darwin');
  }

  private async pullRequestRemotes(thread: ThreadModel) {
    if (!this.supportsPullRequestLinks() || !this.engine.projectGit) {
      throw new Error('Linking pull requests is unavailable in this window.');
    }
    const project = this.folders.get(thread.projectId);
    if (!project || this.deletingThreads.has(thread.id)) throw new Error('Open a chat in a Git project to link a pull request.');
    const worktree = thread.worktree;
    this.requireWorktreeAvailable(worktree);
    const cwd = worktree?.path ?? thread.cwd ?? project.workspaceRoot;
    const selected = await this.engine.request('session/working-directory/get', { sessionId: thread.id });
    if (folderPath(selected?.cwd) !== cwd) throw new Error('The chat is attached to a different Git checkout.');
    const identity = worktree ? { repositoryId: worktree.repositoryId, checkoutId: worktree.checkoutId } : undefined;
    const remotes = await this.engine.projectGit({ cwd, query: { action: 'repositoryRemotes', ...(identity ? { identity } : {}) } });
    this.requireWorktreeAvailable(thread.worktree);
    if (this.threads.get(thread.id) !== thread || this.deletingThreads.has(thread.id)
      || (thread.worktree?.path ?? thread.cwd ?? this.folders.get(thread.projectId)?.workspaceRoot) !== cwd
      || thread.worktree?.checkoutId !== worktree?.checkoutId) {
      throw new Error('The chat changed its Git checkout while checking the pull request.');
    }
    return readRepositoryRemotes(remotes);
  }

  supportsWorkspaceTerminals() { return this.terminals !== undefined; }

  private async workspaceTerminalFolder(input: TerminalOpenInput) {
    await this.start();
    const { threadId } = input;
    const thread = this.threads.get(threadId);
    const available = () => !this.stopped && !this.engineReconnecting && this.threads.get(threadId) === thread
      && !this.deletingThreads.has(threadId);
    if (!thread || thread.builtin || isNativeSubagentThreadId(threadId) || !available()) {
      throw new Error('Open a saved project chat before opening its terminal.');
    }
    if (await this.loaded(threadId, true) !== thread) throw new Error('This chat is unavailable.');
    const project = this.folders.get(thread.projectId);
    const worktree = thread.worktree;
    this.requireWorktreeAvailable(worktree);
    const displayed = folderPath(input.worktreePath ?? input.cwd);
    if (!project || !available() || (displayed !== (worktree?.path ?? project.workspaceRoot) && displayed !== thread.cwd)) {
      throw new Error('Open the terminal from the chat’s current project.');
    }
    await this.ensureSessionResumed(threadId, true);
    const cwd = folderPath((await this.engine.request('session/working-directory/get', { sessionId: threadId }))?.cwd);
    this.requireWorktreeAvailable(thread.worktree);
    if (!available() || thread.worktree?.checkoutId !== worktree?.checkoutId
      || this.folders.get(thread.projectId)?.workspaceRoot !== project.workspaceRoot
      || cwd !== (worktree?.path ?? thread.cwd ?? project.workspaceRoot)) {
      throw new Error('The chat’s terminal folder changed. Reopen the terminal from the current project.');
    }
    return { cwd, worktreePath: worktree?.path ?? null };
  }

  private async changePullRequestLink(thread: ThreadModel, command: Record<string, unknown>) {
    const { host, repository, number } = command;
    if (typeof host !== 'string' || typeof repository !== 'string' || typeof number !== 'number'
      || !Number.isSafeInteger(number) || number < 1) throw new Error('Choose a valid pull request.');
    const key: ThreadPullRequestKey = { host, repository, number };
    const link = command.type === 'thread.pull-request.link'
      ? verifyPullRequest({ ...key, url: typeof command.url === 'string' ? command.url : '' }, await this.pullRequestRemotes(thread), new Date(this.now()).toISOString())
      : null;
    const current = thread.pullRequests;
    const without = current.filter(entry => !samePullRequest(entry, key));
    if (link ? without.length !== current.length : without.length === current.length) return;
    const pullRequests = link ? [...without, link] : without;
    this.threadMetadata.update(thread.id, { pullRequests });
    thread.pullRequests = pullRequests;
    this.changed(thread.id);
  }

  private async mutateGit(cwd: string, mutation: WorkspaceGitMutation, owner?: GitOwner) {
    await this.start();
    if (!this.supportsGitWrite() || !this.engine.projectGitWrite) throw new Error('Git actions are unavailable in this window.');
    const root = folderPath(cwd);
    const project = root ? this.folderAt(root) : undefined;
    const thread = owner?.threadId ? this.threads.get(owner.threadId) : undefined;
    if (owner?.threadId && (!thread || thread.archivedAt !== null || this.deletingThreads.has(thread.id))) {
      throw new Error('Open the active chat before changing its Git checkout.');
    }
    if (thread && (thread.worktree?.path ?? thread.cwd ?? this.folders.get(thread.projectId)?.workspaceRoot) !== root) {
      throw new Error('The chat is attached to a different Git checkout.');
    }
    const attached = thread?.worktree ?? [...this.threads.values()]
      .find(candidate => candidate.worktree?.path === root && !candidate.worktree.removed)?.worktree;
    this.requireWorktreeAvailable(attached);
    if ((!project && !attached) || (owner?.projectId && (attached?.projectId ?? project?.id) !== owner.projectId)) {
      throw new Error('Open this folder as a project before changing its Git checkout.');
    }
    const identity = attached ? { repositoryId: attached.repositoryId, checkoutId: attached.checkoutId } : undefined;
    const output = await this.engine.projectGitWrite({ cwd: root, mutation, ...(identity ? { identity } : {}) });
    if (mutation.type === 'switchRef') {
      const branch = output && typeof output === 'object' && 'refName' in output && typeof output.refName === 'string'
        ? output.refName : null;
      for (const candidate of this.threads.values()) {
        if (candidate.worktree?.path !== root || candidate.worktree.branch === branch) continue;
        candidate.worktree = { ...candidate.worktree, branch };
        try { this.threadMetadata.update(candidate.id, { worktree: candidate.worktree }); } catch { /* The storage warning offers an explicit retry. */ }
        this.changed(candidate.id);
      }
    }
    return output;
  }

  private removeThreadWorktree({ cwd, path, threadId, force }: VcsRemoveWorktreeInput) {
    return this.git.runMutation(path, 'removeWorktree', async () => {
      await this.start();
      await this.withSelectionMutation(async () => {
        if (!this.supportsWorktrees() || !this.engine.projectWorktree) throw new Error('Worktree removal is unavailable in this window.');
        if (!threadId || force) throw new Error('Confirm removal of a worktree from its chat.');
        const thread = this.threads.get(threadId);
        const worktree = thread?.worktree;
        if (!thread || this.deletingThreads.has(threadId)
          || !worktree?.baseRef || worktree.removed || worktree.path !== path || worktree.projectRoot !== cwd
          || this.folders.get(worktree.projectId)?.workspaceRoot !== cwd) {
          throw new Error('This chat has no removable worktree in the selected project.');
        }
        if (!this.sessionsKnown || this.sessionListFailure || this.engineReconnecting) {
          throw new Error('Atelier is still checking which chats use this worktree. Try again when it is ready.');
        }
        if (thread.running || thread.engineRunning || thread.activeRunId() || thread.hasPendingApproval()
          || this.homePrompts.has(threadId) || this.resumingSessions.has(threadId)
          || [...this.sendAttempts.values()].some(attempt => attempt.threadId === threadId && attempt.pending)) {
          throw new Error('Wait for the current turn to finish before removing its worktree.');
        }
        if (this.folderAt(path) || this.threadMetadata.hasOtherWorktree(path, threadId)
          || [...this.threads.values()].some(candidate => candidate.id !== threadId
            && (candidate.worktree ? candidate.worktree.path === path && !candidate.worktree.removed : candidate.cwd === path))) {
          throw new Error('Another chat or project still uses this worktree.');
        }
        const action = await this.engine.projectActionStatus?.(threadId);
        if (action?.status === 'running' || action?.status === 'stopping') {
          throw new Error('Stop the project action before removing this worktree.');
        }
        const { repositoryId, checkoutId } = worktree;
        await this.engine.projectWorktree({ cwd, request: {
          type: 'remove', threadId, worktreePath: path, identity: { repositoryId, checkoutId },
        } });
        const removed: ThreadWorktree = { ...worktree, removed: true };
        thread.worktree = removed;
        try { this.threadMetadata.update(threadId, { worktree: removed }); } catch { /* File removal succeeded; storage offers retry. */ }
        this.changed(threadId);
        void this.git.refresh({ cwd }).catch(() => undefined);
      });
    });
  }

  private requireWorktreeAvailable(worktree: ThreadWorktree | null | undefined) {
    if (worktree?.removed) throw new Error('This worktree was removed. Start a new chat to continue.');
    if (worktree && this.git.isRemoving(worktree.path)) throw new Error('This worktree is being removed.');
  }

  private async confirmWorktree(worktree: ThreadWorktree) {
    this.requireWorktreeAvailable(worktree);
    if (!this.supportsWorktrees() || !this.engine.projectWorktree) throw new Error('Worktrees are unavailable in this window.');
    const confirmed = await this.engine.projectWorktree({
      cwd: worktree.projectRoot,
      request: { type: 'reuse', worktreePath: worktree.path },
    });
    if (confirmed.path !== worktree.path || confirmed.repositoryId !== worktree.repositoryId || confirmed.checkoutId !== worktree.checkoutId) {
      throw new Error('The saved worktree folder or repository has changed. Open the correct worktree before starting a new chat.');
    }
    this.requireWorktreeAvailable(worktree);
    return confirmed;
  }

  private async prepareThreadWorktree(threadId: string, folder: FolderProject | undefined, strategy: WorktreeStrategy) {
    if (!folder || !this.supportsWorktrees() || !this.engine.projectWorktree) {
      throw new Error('Open a local Git project before choosing a worktree.');
    }
    if (!this.storage) throw new Error('Atelier cannot save a worktree for this chat.');
    if (strategy.type === 'worktree' && strategy.startFromOrigin) throw new Error('Choose a branch already available locally.');
    const previous = readThreadWorktree(this.threadMetadata.get(threadId).worktree);
    if (previous) {
      const sameChoice = strategy.type === 'existing_worktree'
        ? previous.path === strategy.worktreePath
        : previous.baseRef === strategy.baseRef;
      if (previous.projectId !== folder.id || previous.projectRoot !== folder.workspaceRoot
        || !sameChoice || (strategy.branch && previous.branch !== strategy.branch)) {
        throw new Error('This chat already has a worktree. Start a new chat to change it.');
      }
      await this.confirmWorktree(previous);
      return previous;
    }
    const request: WorktreeRequest = strategy.type === 'worktree'
      ? { type: 'create', threadId, baseRef: strategy.baseRef, branch: strategy.branch }
      : { type: 'reuse', worktreePath: strategy.worktreePath, branch: strategy.branch };
    const checkout = await this.engine.projectWorktree({ cwd: folder.workspaceRoot, request });
    const worktree = readThreadWorktree({
      ...checkout, projectId: folder.id, projectRoot: folder.workspaceRoot,
      ...(strategy.type === 'worktree' ? { baseRef: strategy.baseRef, ownerThreadId: threadId } : {}),
    });
    if (!worktree || (strategy.type === 'existing_worktree' && worktree.path !== strategy.worktreePath)) {
      throw new Error('The Git worktree could not be confirmed.');
    }
    try { this.threadMetadata.update(threadId, { worktree }); }
    catch { throw new Error(`The worktree is at ${worktree.path}. Atelier could not save the chat's worktree. Retry saving window data before sending.`); }
    return worktree;
  }

  private async bindThreadWorktree(threadId: string, worktree: ThreadWorktree) {
    const registered = await this.engine.request('hoh/workspace/add', { cwd: worktree.path });
    if (folderPath(registered?.cwd) !== worktree.path) throw new Error('The worktree folder changed before Atelier could register it.');
    const bound = await this.engine.request('session/working-directory/set', { sessionId: threadId, path: worktree.path });
    if (folderPath(bound?.cwd) !== worktree.path) throw new Error('The worktree folder changed before Atelier could open it.');
  }

  private async requireThreadWorktree(thread: ThreadModel) {
    const worktree = thread.worktree;
    if (!worktree) return;
    const confirmed = await this.confirmWorktree(worktree);
    const bound = await this.engine.request('session/working-directory/get', { sessionId: thread.id });
    if (folderPath(bound?.cwd) !== worktree.path) throw new Error('The chat is no longer bound to its saved worktree folder.');
    this.requireWorktreeAvailable(thread.worktree);
    return confirmed;
  }

  private async inheritThreadWorktree(source: ThreadModel, targetId: string): Promise<ThreadWorktree | null> {
    const worktree = source.worktree;
    if (!worktree) return null;
    await this.requireThreadWorktree(source);
    // Keep the association if the engine commits the branch but its receipt is lost.
    this.threadMetadata.update(targetId, { worktree });
    return worktree;
  }

  private delegationWorktreeProject(source: ThreadModel) {
    const folder = this.folders.get(source.projectId);
    if (!folder || !this.storage || !this.supportsWorktrees()) return undefined;
    if (!source.worktree) return source.cwd === folder.workspaceRoot ? folder : undefined;
    return source.cwd === source.worktree.path && source.worktree.projectRoot === folder.workspaceRoot
      && source.worktree.projectId === folder.id ? folder : undefined;
  }

  private async prepareDelegatedWorkspace(parent: ThreadModel, childId: string, isolated: boolean) {
    const saved = readThreadWorktree(this.threadMetadata.get(childId).worktree);
    const ownsCheckout = saved?.ownerThreadId === childId;
    if (!isolated) {
      if (ownsCheckout) throw new Error('This delegated chat already has its own worktree.');
      return await this.inheritThreadWorktree(parent, childId);
    }
    const folder = this.delegationWorktreeProject(parent);
    if (!folder) throw new Error('Open the parent chat in its local Git project before choosing a new worktree.');
    if (!ownsCheckout && (saved || await this.readSessionSummary(childId))) {
      throw new Error('This delegated chat already uses a different working folder.');
    }
    const parentCheckout = await this.requireThreadWorktree(parent);
    const parentCommit = parentCheckout?.head;
    if (parent.worktree && (!parentCommit || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(parentCommit))) {
      throw new Error('The parent worktree has no confirmed Git commit.');
    }
    // Retry the same selected checkout even if the parent's branch has advanced.
    const baseRef = saved?.baseRef ?? parentCommit ?? 'HEAD';
    return await this.prepareThreadWorktree(childId, folder, { type: 'worktree', baseRef, startFromOrigin: false });
  }

  /**
   * A new chat in the engine: a session id it has not seen is created by asking for its folder (the
   * engine's default one, "No project"). A chat in a folder project is moved to that folder before its
   * first message, by the request the current window uses for the person's folder choice; the Tauri host
   * may ask the person to allow it. Claude then runs in that folder.
   */
  private async createThread(
    threadId: string,
    title: string | undefined,
    model: string | undefined,
    mode: T3RuntimeMode | undefined,
    projectId?: unknown,
    providerInstanceId?: unknown,
    interactionMode?: unknown,
    automaticTitle?: boolean,
    workspaceStrategy?: WorktreeStrategy,
    lan?: AbortSignal,
  ) {
    const interaction = interactionModeOf(interactionMode);
    this.requireReadyProviderForNewChat();
    await this.requireAccess();
    const processGeneration = this.accessProcessGeneration;
    this.creatingThreads.add(threadId);
    this.registerLocalImageContext(threadId);
    this.failedLocalImageContexts.delete(threadId);
    try {
      return await this.withSelectionMutation(async () => {
        lan?.throwIfAborted();
        const executor = executorOf(providerInstanceId ?? instanceOf(this.defaultExecutor()));
        this.requireInteraction(executor, interaction);
        if (isFullAccessExecutor(executor) && mode !== 'full-access') throw new Error(fullAccessRequired(executor));
        const chosenModel = model ?? this.model(executor);
        const requestedMode = accessModeOf(mode ?? runtimeModeOf(this.defaultMode));
        const chosenMode = executor === 'codex' ? await this.resolveCodexAccessMode(requestedMode) : requestedMode;
        if (this.stopped || processGeneration !== this.accessProcessGeneration) throw new Error(this.accessError ?? 'Executor access mode is unknown while the engine is unavailable.');
        const already = this.threads.get(threadId);
        if (already) {
          if (lan) throw new Error('This chat already exists. Open it to continue.');
          if (typeof projectId === 'string' && projectId !== already.projectId) {
            throw new Error('A conversation cannot change its project folder. Start a new chat.');
          }
          if (already.executor !== executor || already.model !== chosenModel || already.mode !== chosenMode) {
            throw new Error('Concurrent creation requested a different executor, model, or access mode for this conversation.');
          }
          if (workspaceStrategy || already.worktree) throw new Error('This chat has already opened a workspace. Reopen it before retrying.');
          if (already.cwd) this.settleLocalImageContext(threadId, already);
          return already;
        }
        const folder = typeof projectId === 'string' && projectId !== HOH_PROJECT_ID ? this.folders.get(projectId) : undefined;
        if (typeof projectId === 'string' && projectId !== HOH_PROJECT_ID && !folder) throw new Error('This project does not exist.');
        if (!workspaceStrategy && readThreadWorktree(this.threadMetadata.get(threadId).worktree)) {
          throw new Error('This draft already has a worktree. Select it before resuming the draft.');
        }
        const worktree = workspaceStrategy ? await this.prepareThreadWorktree(threadId, folder, workspaceStrategy) : null;
        const previous = assistantId(threadId) ? { executor: this.selectedExecutor, model: this.selectedModel } : null;
        const directory = await (async () => {
          try {
            if (lan) {
              const access: ExecutorAccessGetResult = await this.engine.request('hoh/executor/access/get', { executor });
              const persisted = await this.readSessionSummary(threadId);
              lan.throwIfAborted();
              if (persisted || this.threads.has(threadId)) throw new Error('This chat already exists. Open it to continue.');
              if (access.selected.executor !== executor || access.selected.model !== chosenModel) {
                throw new Error('Choose a different agent or model on the host before starting this chat.');
              }
              if (folder && (this.folders.get(folder.id) !== folder || folder.archivedAt !== null)) {
                throw new Error('This project is unavailable.');
              }
            } else {
              await this.applyModelLocked(executor, chosenModel);
            }
            // working-directory/get creates the SDK session. Keep select → create → binding check →
            // per-session access under this lock: the engine's global selection must not be changed by
            // another Claude/Codex launch in between.
            return await this.engine.request('session/working-directory/get', { sessionId: threadId });
          } finally {
            if (previous) await this.applyModelLocked(previous.executor, previous.model ?? undefined);
          }
        })();
        lan?.throwIfAborted();
        this.resumedSessions.add(threadId);
        this.setWorkspaceRoot(directory?.cwd);
        const bound = await this.engine.request('hoh/executor/access/get', { executor, sessionId: threadId });
        if (bound?.session?.executor !== executor || bound?.session?.model !== chosenModel) {
          throw new Error('The engine bound the new conversation to a different executor or model. The message was not sent.');
        }
        lan?.throwIfAborted();
        if (worktree) {
          await this.bindThreadWorktree(threadId, worktree);
        } else if (folder) {
          const set = await this.engine.request('session/working-directory/set', { sessionId: threadId, path: folder.workspaceRoot });
          // A typed `~/…` root becomes the folder the engine resolved, so chats' recorded folders match it.
          const resolved = folderPath(set?.cwd);
          if (resolved !== folder.workspaceRoot && !folder.workspaceRoot.startsWith('~/')) {
            throw new Error('The project folder changed since it was selected. Select it again before sending a message.');
          }
          if (resolved && resolved !== folder.workspaceRoot && folder.workspaceRoot.startsWith('~') && !this.folderAt(resolved)) {
            folder.workspaceRoot = resolved;
            folder.updatedAt = this.now();
            this.emitProject(folderProject(folder));
          }
        }
        const secretary = this.secretaryContexts.has(threadId);
        const thread = new ThreadModel({
          id: threadId, title: secretary ? SECRETARY_TITLE : title,
          automaticTitle: secretary ? false : automaticTitle,
          createdAt: this.now(), model: chosenModel, mode: this.defaultMode, executor,
          projectId: folder?.id ?? HOH_PROJECT_ID,
        });
        thread.pluginAuthoringPrefixes = this.pluginAuthoringPrefixes;
        thread.setInteractionMode(interaction);
        this.interactions.set(threadId, interaction);
        thread.worktree = worktree;
        thread.cwd = worktree?.path ?? (folder ? folder.workspaceRoot : folderPath(directory?.cwd) || null);
        thread.loaded = true;
        await this.requireAccess();
        lan?.throwIfAborted();
        await this.setSessionMode(thread, chosenMode, processGeneration);
        const verified = await this.engine.request('hoh/executor/access/get', { executor, sessionId: threadId });
        if (verified?.session?.executor !== executor || verified?.session?.model !== chosenModel || verified?.session?.runtimeMode !== thread.mode) {
          throw new Error('The engine did not retain the requested executor, model, and access mode. The message was not sent.');
        }
        if (!secretary && automaticTitle === false && thread.title.trim()) thread.composerTitleSeed = thread.title;
        this.threads.set(threadId, thread);
        this.homes.set(threadId, thread.projectId);
        if (secretary) this.titles.set(threadId, SECRETARY_TITLE);
        this.save();
        if (!folder) this.showProject();
        this.changed(threadId);
        if (thread.cwd) this.settleLocalImageContext(threadId, thread);
        return thread;
      });
    } catch (error) {
      if (this.threadSinks.has(threadId)) this.failedLocalImageContexts.add(threadId);
      this.settleLocalImageContext(threadId, undefined);
      throw error;
    } finally {
      this.creatingThreads.delete(threadId);
    }
  }

  /** A draft can be created before T3's project picker settles. Honour the explicit project on
   * launch as the authoritative choice, before the first prompt reaches Claude. */
  private validateLaunchProject(thread: ThreadModel, projectId: unknown): FolderProject | null {
    if (typeof projectId !== 'string' || projectId === thread.projectId) return null;
    if (thread.worktree || thread.userMessageCount() > 0) throw new Error('A conversation cannot change its project folder. Start a new chat.');
    if (projectId === HOH_PROJECT_ID) {
      // Moving an existing engine session back to its implicit startup folder has no safe typed
      // operation. T3 creates scratch drafts in scratch already, so never guess a broader path.
      if (thread.projectId !== HOH_PROJECT_ID) throw new Error('An existing project chat cannot be moved to No project.');
      return null;
    }
    const folder = this.folders.get(projectId);
    if (!folder) throw new Error('This project does not exist.');
    return folder;
  }

  private async selectLaunchProject(thread: ThreadModel, folder: FolderProject | null) {
    if (!folder) return;
    const set = await this.engine.request('session/working-directory/set', { sessionId: thread.id, path: folder.workspaceRoot });
    const resolved = folderPath(set?.cwd);
    if (resolved && resolved !== folder.workspaceRoot && !folder.workspaceRoot.startsWith('~')) throw new Error('The selected project folder changed. Select it again.');
    if (resolved && resolved !== folder.workspaceRoot && folder.workspaceRoot.startsWith('~') && !this.folderAt(resolved)) {
      folder.workspaceRoot = resolved;
      folder.updatedAt = this.now();
      this.emitProject(folderProject(folder));
    }
    thread.cwd = resolved || folder.workspaceRoot;
    thread.projectId = folder.id;
    this.homes.set(thread.id, folder.id);
    this.save();
    this.changed(thread.id);
  }

  // ---- folder projects ("Add project") ----

  private emitProject(project: Record<string, unknown>) {
    this.pluginCreatorChanged();
    this.sequence++;
    for (const sink of this.shellSinks) sink.emit({ kind: 'project.updated', sequence: this.sequence, project });
  }

  /** The folder exists and can be read, when the Tauri host can list folders; otherwise the first chat in it tells. */
  private async checkFolder(root: string, fail: (message: string) => RpcFailure) {
    if (!this.engine.browseFolders) return;
    const windows = this.platform?.os === 'windows';
    const hasSeparator = windows ? /[\\/]$/.test(root) : root.endsWith('/');
    const partialPath = hasSeparator ? root : root + (windows ? '\\' : '/');
    try { await this.engine.browseFolders({ partialPath }); }
    catch (error) { throw fail(`The folder ${root} cannot be opened: ${englishError(error, 'it does not exist or cannot be read.')}`); }
  }

  private async selectLaunchWorktree(thread: ThreadModel, projectId: string, strategy: WorktreeStrategy) {
    if (!thread.loaded || thread.archivedAt !== null) throw new Error('Open the chat before changing its working folder.');
    await this.requireAccess();
    await this.withSelectionMutation(async () => {
      const binding = readThreadWorktree(this.threadMetadata.get(thread.id).worktree);
      if ((!binding || thread.cwd !== binding.path) && (thread.running || thread.engineRunning || thread.userMessageCount() > 0)) {
        throw new Error('A started chat cannot change its working folder. Start a new chat for this worktree.');
      }
      const worktree = await this.prepareThreadWorktree(thread.id, this.folders.get(projectId), strategy);
      if (!thread.worktree || thread.cwd !== worktree.path) await this.bindThreadWorktree(thread.id, worktree);
      thread.worktree = worktree;
      thread.cwd = worktree.path;
      thread.projectId = worktree.projectId;
      this.homes.set(thread.id, worktree.projectId);
      this.save();
      this.changed(thread.id);
    });
  }

  private async addFolderProject(input: {
    projectId: string; root: string; title: string; requireSaved?: true;
  }, fail: (message: string) => RpcFailure) {
    const { projectId, root } = input;
    if (!isProjectFolderPath(root, this.platform?.os === 'windows')) throw fail('Use the full path of the folder.');
    if (this.folderAt(root)) throw fail(`${root} is already a project.`);
    if (!projectId || projectId === HOH_PROJECT_ID || this.folders.has(projectId)) throw fail('This project id is taken.');
    await this.checkFolder(root, fail);
    // The person's action in the main window confirms this folder in the engine, even before its first chat.
    let added: string;
    try {
      const resolved = folderPath((await this.engine.request('hoh/workspace/add', { cwd: root }))?.cwd);
      if (input.requireSaved && resolved !== root) throw new Error('The project folder changed.');
      added = resolved || root;
    } catch (error) {
      throw fail(`The folder ${root} cannot be a project: ${englishError(error, 'HoH refused it.')}`);
    }
    if (this.folderAt(added)) throw fail(`${added} is already a project.`);
    if (this.folders.has(projectId)) throw fail('This project id is taken.');
    const at = this.now();
    const project: FolderProject = {
      id: projectId, title: input.title || titleOf(root), workspaceRoot: added,
      createdAt: at, updatedAt: at, pinnedAt: null, archivedAt: null,
    };
    this.folders.set(projectId, project);
    if (input.requireSaved && !this.save()) {
      this.folders.delete(projectId);
      throw fail('Atelier could not save the project in the sidebar.');
    }
    let movedThread = false;
    for (const thread of this.threads.values()) {
      if (folderPath(thread.cwd) !== added) continue;
      this.placeByFolder(thread, false);
      movedThread = true;
    }
    if (!input.requireSaved || movedThread) this.save();
    this.emitProject(folderProject(project));
    return project;
  }

  private async createNamedProject(payload: { name?: unknown }) {
    await this.start();
    const fail = (message: string) => new RpcFailure({ _tag: 'OrchestrationDispatchCommandError', message });
    const name = typeof payload.name === 'string' ? payload.name.trim() : '';
    if (!name || name.length > 200) throw fail('Enter a project name of 1 to 200 characters.');
    if (!this.newProjectsRoot || !this.engine.createNamedProject) throw fail('New Project is unavailable in this window.');
    if (!this.storage) throw fail('Atelier cannot save a project in this window.');
    let created: Awaited<ReturnType<NonNullable<HohEngine['createNamedProject']>>>;
    try { created = await this.engine.createNamedProject(name); }
    catch (error) { throw fail(englishError(error, 'Could not create the project folder.')); }
    const projectId = `project-${globalThis.crypto?.randomUUID?.() ?? `${this.now()}-${Math.random().toString(36).slice(2)}`}`;
    const root = folderPath(created.workspaceRoot);
    try {
      const project = await this.addFolderProject({ projectId, root, title: name, requireSaved: true }, fail);
      return { projectId, workspaceRoot: project.workspaceRoot, ...(created.commitError ? { commitError: created.commitError } : {}) };
    } catch (error) {
      throw fail(`${englishError(error, 'Could not add the new project.')} The folder is in ${root}. Use Add Project → Local folder to open it again.`);
    }
  }

  private supportsProjectIcons() {
    return !!this.engine.readProjectIcon && (this.platform?.os === 'linux' || this.platform?.os === 'darwin');
  }

  private async projectIconAsset(resource: Extract<AssetResource, { _tag: 'project-favicon' | 'draft-workspace-file' }>) {
    await this.start();
    const project = this.folderAt(resource.cwd);
    const fallback = () => ({
      relativeUrl: '/api/assets/project/project-favicon-missing',
      expiresAt: this.now() + UPLOAD_TTL_MS,
    });
    const saved = resource._tag === 'project-favicon';
    const missing = () => new RpcFailure({ _tag: 'AssetWorkspaceAssetNotFoundError', resource });
    const path = saved ? project?.faviconPath ?? null : readProjectFaviconPath(resource.path);
    if (!project || project.workspaceRoot !== resource.cwd || (!saved && !path) || !this.supportsProjectIcons()) {
      if (saved) return fallback();
      throw missing();
    }
    let image: LocalImageAsset | null;
    try { image = await this.engine.readProjectIcon!({ cwd: resource.cwd, path: path ?? null }); }
    catch {
      if (saved) return fallback();
      throw missing();
    }
    if (this.stopped || this.folderAt(resource.cwd) !== project || (saved && path !== (project.faviconPath ?? null))
      || !image || !LOCAL_IMAGE_TYPES.has(image.mimeType) || image.sizeBytes < 1 || image.sizeBytes > PROJECT_ICON_BYTES) {
      if (saved) return fallback();
      throw missing();
    }
    const key = `${resource.cwd}\0${path ?? ''}`;
    const previous = lruGet(this.projectIconUrls, key);
    if (previous?.revision === image.fileRevision) {
      return { relativeUrl: previous.url, expiresAt: this.now() + UPLOAD_TTL_MS };
    }
    const bytes = bytesOfBase64(image.dataBase64);
    if (bytes.length !== image.sizeBytes) throw missing();
    const url = URL.createObjectURL(new Blob([bytes], { type: image.mimeType }));
    if (previous) URL.revokeObjectURL(previous.url);
    else if (this.projectIconUrls.size >= PROJECT_ICON_URL_LIMIT) {
      const oldest = this.projectIconUrls.entries().next().value;
      if (oldest) {
        URL.revokeObjectURL(oldest[1].url);
        this.projectIconUrls.delete(oldest[0]);
      }
    }
    this.projectIconUrls.set(key, { url, revision: image.fileRevision });
    return { relativeUrl: url, expiresAt: this.now() + UPLOAD_TTL_MS };
  }

  /** T3's `projects.mutate` (packages/contracts/src/project.ts `ProjectMutation`); answers T3's `Project`. */
  private async mutateProject(mutation: Record<string, any>) {
    await this.start();
    const fail = (message: string) => new RpcFailure({ _tag: 'ProjectMutationError', commandId: String(mutation.commandId ?? 'unknown'), message });
    const projectId = String(mutation.projectId ?? '');
    const answer = (project: FolderProject, deletedAt: string | null = null) => ({ ...folderProject(project), deletedAt });
    switch (mutation.type) {
      case 'project.create': {
        const title = typeof mutation.title === 'string' ? mutation.title.trim() : '';
        return answer(await this.addFolderProject({ projectId, root: folderPath(mutation.workspaceRoot), title }, fail));
      }
      case 'project.update': {
        if (projectId === HOH_PROJECT_ID) return { ...hohProject(this.workspaceRoot, this.startedAt), deletedAt: null };
        const project = this.folders.get(projectId);
        if (!project) throw fail('This project does not exist.');
        const icon = readProjectIcon(mutation.projectIcon);
        if (mutation.projectIcon !== undefined && icon === undefined) throw fail('Choose a valid project icon.');
        const favicon = readProjectFaviconPath(mutation.faviconPath);
        if (mutation.faviconPath !== undefined && favicon === undefined) {
          throw fail('Choose a PNG, JPEG, GIF, or WebP file inside the project.');
        }
        const validateFavicon = async (cwd: string) => {
          if (!favicon) return;
          if (!this.supportsProjectIcons()) throw fail('Project image icons are unavailable in this window.');
          try {
            if (!await this.engine.readProjectIcon!({ cwd, path: favicon })) throw new Error('The image could not be read.');
          } catch (error) {
            throw fail(englishError(error, 'Could not read the project icon.'));
          }
        };
        if (mutation.workspaceRoot !== undefined && folderPath(mutation.workspaceRoot) !== project.workspaceRoot) {
          const requestedRoot = folderPath(mutation.workspaceRoot);
          if (!isProjectFolderPath(requestedRoot, this.platform?.os === 'windows')) throw fail('Use the full path of the folder.');
          const previousRoot = project.workspaceRoot;
          const verifyCurrentProject = () => {
            if (this.folders.get(projectId) !== project || project.workspaceRoot !== previousRoot) {
              throw fail('The project changed. Choose its new folder again.');
            }
            const active = [...this.threads.values()].some(thread => thread.projectId === projectId
              && (thread.running || thread.engineRunning
                || thread.projection().runtimeRequests.some(request => request.status === 'pending')));
            if (active) throw fail('Stop active chats in this project before changing its folder.');
          };
          verifyCurrentProject();
          const duplicate = this.folderAt(requestedRoot);
          if (duplicate && duplicate.id !== projectId) throw fail(`${requestedRoot} is already a project.`);
          await this.checkFolder(requestedRoot, fail);
          verifyCurrentProject();
          let movedRoot: string;
          try { movedRoot = folderPath((await this.engine.request('hoh/workspace/add', { cwd: requestedRoot }))?.cwd) || requestedRoot; }
          catch (error) { throw fail(`The folder ${requestedRoot} cannot be a project: ${englishError(error, 'HoH refused it.')}`); }
          if (favicon) await validateFavicon(movedRoot);
          verifyCurrentProject();
          const movedDuplicate = this.folderAt(movedRoot);
          if (movedDuplicate && movedDuplicate.id !== projectId) throw fail(`${movedRoot} is already a project.`);
          for (const thread of this.threads.values()) {
            if (thread.projectId !== projectId) continue;
            // Existing provider sessions may pin their original cwd. Preserve that binding
            // for chats with messages; an empty draft will use the new project folder.
            if (thread.loaded && !thread.bindingKnown && thread.userMessageCount() === 0) thread.cwd = movedRoot;
            else thread.cwd ??= previousRoot;
          }
          project.workspaceRoot = movedRoot;
          if (project.title === titleOf(previousRoot)) project.title = titleOf(movedRoot);
        } else if (favicon) {
          const root = project.workspaceRoot;
          const previousFavicon = project.faviconPath;
          await validateFavicon(root);
          if (this.folders.get(projectId) !== project || project.workspaceRoot !== root || project.faviconPath !== previousFavicon) {
            throw fail('The project changed. Choose the icon again.');
          }
        }
        if (typeof mutation.title === 'string' && mutation.title.trim()) project.title = mutation.title.trim();
        if (icon !== undefined) project.projectIcon = icon;
        if (favicon !== undefined) project.faviconPath = favicon;
        if (typeof mutation.pinned === 'boolean') project.pinnedAt = mutation.pinned ? project.pinnedAt ?? this.now() : null;
        if (typeof mutation.archived === 'boolean') project.archivedAt = mutation.archived ? project.archivedAt ?? this.now() : null;
        project.updatedAt = this.now();
        this.save();
        this.emitProject(folderProject(project));
        return answer(project);
      }
      case 'project.delete': {
        if (projectId === HOH_PROJECT_ID) throw fail('"No project" cannot be removed.');
        const project = this.folders.get(projectId);
        if (!project) throw fail('This project does not exist.');
        // HoH keeps every chat; a project with chats stays (T3 removes its threads only on a forced delete).
        if ([...this.threads.values()].some(thread => thread.projectId === projectId)) throw fail('This project still has chats.');
        this.folders.delete(projectId);
        this.pluginCreatorChanged();
        for (const [threadId, home] of this.homes) if (home === projectId) this.homes.delete(threadId);
        this.save();
        this.sequence++;
        for (const sink of this.shellSinks) sink.emit({ kind: 'project.removed', sequence: this.sequence, projectId });
        return answer(project, new Date(this.now()).toISOString());
      }
      default:
        throw fail('Not available in HoH.');
    }
  }

  /** T3's folder list for "Add project" (apps/server WorkspaceEntries.browse), from the Tauri host. */
  private async browse(payload: Record<string, any>) {
    const partialPath = typeof payload.partialPath === 'string' ? payload.partialPath : '';
    const cwd = typeof payload.cwd === 'string' && payload.cwd.trim() ? payload.cwd : undefined;
    const fail = (message: string) => new RpcFailure({
      _tag: 'FilesystemBrowseError', ...(partialPath.trim() ? { partialPath } : {}), ...(cwd ? { cwd } : {}), failure: 'read_directory_failed', message,
    });
    if (!this.engine.browseFolders) throw fail('This HoH window cannot list folders. Type the full path of the folder.');
    let listing;
    try { listing = await this.engine.browseFolders({ partialPath, ...(cwd ? { cwd } : {}) }); }
    catch (error) { throw fail(englishError(error, `Failed to browse '${partialPath}'.`)); }
    const entries = (Array.isArray(listing?.entries) ? listing.entries : [])
      .filter(entry => typeof entry?.name === 'string' && entry.name.trim() && typeof entry.fullPath === 'string' && entry.fullPath.trim())
      .map(entry => ({ name: entry.name, fullPath: entry.fullPath }));
    return { parentPath: folderPath(listing?.parentPath) || '/', entries };
  }

  /** Lists the "No project" project; its threads may follow it in the list. */
  private showProject() {
    if (this.projectShown) return;
    this.projectShown = true;
    this.projectChanged();
  }

  private projectChanged() {
    if (!this.projectShown) return;
    this.sequence++;
    for (const sink of this.shellSinks) sink.emit({ kind: 'project.updated', sequence: this.sequence, project: hohProject(this.workspaceRoot, this.startedAt) });
  }

  /** The folder chats work in, as the engine names it: the project's root in T3. */
  private setWorkspaceRoot(cwd: unknown) {
    const root = folderPath(cwd);
    if (!root) return;
    this.workspaceKnown = true;
    if (root === this.workspaceRoot) return;
    this.workspaceRoot = root;
    this.save();
    this.projectChanged();
    this.configChanged();
  }

  /**
   * The access mode is the person's choice in T3's composer; the engine applies it (and alone decides
   * what a model may do) before the turn it was chosen for starts. T3 sends the choice with the send:
   * `thread.runtime-mode.set` before the message of a started thread (ChatView.tsx
   * `persistThreadSettingsForNextTurn`), the launch's `runtimeMode` for a new one (the composer's choice,
   * else the default setting this host reports; useComposerSend.ts). The privileged call names the
   * concrete session and carries the exact four-state mode as well as its downgrade-safe projection.
   */
  private async applyMode(thread: ThreadModel, mode: T3RuntimeMode | undefined) {
    if (!mode) return;
    if (thread.builtin) return;
    if (!thread.bindingKnown) throw new Error('Conversation executor and access mode are unavailable.');
    await this.requireAccess();
    const processGeneration = this.accessProcessGeneration;
    const requested = accessModeOf(mode);
    const wanted = thread.executor === 'codex' ? await this.resolveCodexAccessMode(requested) : requested;
    if (isFullAccessExecutor(thread.executor) && wanted !== 'full') throw new Error(fullAccessRequired(thread.executor));
    await this.setSessionMode(thread, wanted, processGeneration);
  }

  private async resolveCodexAccessMode(requested: HohAccessMode): Promise<HohAccessMode> {
    const cached = this.discoveries.codex;
    const cachedModes = cached?.supportedRuntimeModes;
    if (cachedModes === undefined || cachedModes.includes(requested)) return requested;
    const found = await this.readProvider('codex');
    if (!found) return codexAccessMode(this.discoveries.codex ?? cached, requested);
    return codexAccessMode(found, requested);
  }

  private async setSessionMode(thread: ThreadModel, wanted: HohAccessMode, processGeneration: number) {
    if (this.stopped || processGeneration !== this.accessProcessGeneration) throw new Error(this.accessError ?? 'Executor access mode is unknown while the engine is unavailable.');
    this.modeRevision++;
    this.modeGenerations.set(thread.id, (this.modeGenerations.get(thread.id) ?? 0) + 1);
    // thread.mode describes the running launch; the engine may have a different pending choice.
    // Always submit the person's choice, including a return to the currently displayed mode.
    await this.engine.request('hoh/executor/access/set', {
      executor: thread.executor,
      sessionId: thread.id,
      mode: wanted === 'full' ? 'full' : 'confirm',
      runtimeMode: wanted,
    });
    if (processGeneration !== this.accessProcessGeneration) throw new Error(this.accessError ?? 'Executor access mode is unknown while the engine is unavailable.');
    this.sessionAccessKnown.add(thread.id);
    await this.refreshThreadMode(thread, wanted);
  }

  /** Reconcile the projection with the engine's current launch, never with the browser's request. */
  private async refreshThreadMode(thread: ThreadModel, fallback = thread.mode) {
    const generation = this.modeGenerations.get(thread.id) ?? 0;
    const process = this.accessProcessGeneration;
    const revision = this.nextSessionAccessRevision(thread.id);
    try {
      const own = (await this.engine.request('hoh/executor/access/get', { executor: thread.executor, sessionId: thread.id }))?.session;
      if (this.stopped || process !== this.accessProcessGeneration || (this.modeGenerations.get(thread.id) ?? 0) !== generation ||
          revision < (this.sessionAccessApplied.get(thread.id) ?? 0)) return;
      // A just-created SDK session may not expose its executor binding until its first prompt.
      // access/set already accepted `fallback`, and there is no running launch to contradict it.
      if (!own) {
        if (thread.mode !== fallback) { thread.mode = fallback; this.changed(thread.id); }
        return;
      }
      const hadBinding = thread.bindingKnown;
      let bindingChanged = false;
      if (isHohExecutor(own.executor) && exactMode(own.runtimeMode)) {
        if (thread.bindingKnown && thread.executor !== own.executor) return;
        this.sessionAccessApplied.set(thread.id, revision);
        bindingChanged = !thread.bindingKnown || thread.executor !== own.executor;
        thread.executor = own.executor;
        thread.bindingKnown = true;
        if (!thread.hasConfirmedModel && typeof own.model === 'string' && own.model && own.model !== 'unknown') {
          thread.model = this.preferredKimiModel(thread.id, thread.executor) ?? own.model;
          bindingChanged = true;
        }
      }
      this.sessionAccessKnown.add(thread.id);
      const actual = effectiveSessionMode(own, fallback);
      const runningInteraction = runningInteractionMode(own);
      const planChanged = thread.runningInteractionMode !== runningInteraction;
      thread.setRunningInteractionMode(runningInteraction);
      if (thread.mode !== actual || planChanged || bindingChanged) { thread.mode = actual; this.changed(thread.id); }
      if (!hadBinding && thread.bindingKnown && thread.executor === 'codex') this.maybeGenerateAutomaticTitle(thread);
    } catch { /* keep the last engine-reported value until the bridge answers again */ }
  }

  private async withSelectionMutation<T>(operation: () => Promise<T>): Promise<T> {
    let release!: () => void;
    const previous = this.selectionTail;
    this.selectionTail = new Promise<void>(resolve => { release = resolve; });
    await previous;
    try { return await operation(); } finally { release(); }
  }

  /** Caller holds `selectionTail`; createThread keeps this through session binding verification. */
  private async applyModelLocked(executor: HohExecutor, model: string | undefined) {
    if (!model || (executor === this.selectedExecutor && model === this.selectedModel)) return;
    this.modelRevision++;
    await this.engine.request('hoh/executor/select', { executor, model });
    this.selectedExecutor = executor;
    this.selectedModel = model;
    this.configChanged();
  }

  private async applyModel(executor: HohExecutor, model: string | undefined) {
    await this.withSelectionMutation(() => this.applyModelLocked(executor, model));
  }

  canEditUserMessage(threadId: string, messageId: string) {
    const thread = this.threads.get(threadId);
    return Boolean(thread?.bindingKnown && !thread.builtin && thread.editableUserMessage(messageId));
  }

  async editUserMessage(threadId: string, messageId: string, text: string): Promise<string> {
    const stopGeneration = this.stopGeneration;
    await this.start();
    const source = await this.loaded(threadId);
    return this.withSelectionMutation(async () => {
      if (!source || !this.canEditUserMessage(threadId, messageId)
        || this.deletingThreads.has(threadId) || this.threads.get(threadId) !== source) {
        throw new Error('This message is no longer available to edit.');
      }
      if (source.running || source.activeRunId()) throw new Error('Stop the current turn before editing a message.');
      const prompt = text.trim();
      if (!prompt) throw new Error('Enter a message.');
      const original = source.editableUserMessage(messageId)!;
      const operationBytes = new TextEncoder().encode(JSON.stringify([threadId, messageId, prompt]));
      const operationDigest = await globalThis.crypto.subtle.digest('SHA-256', operationBytes);
      const operationId = [...new Uint8Array(operationDigest)].map(byte => byte.toString(16).padStart(2, '0')).join('');
      const id = `${operationId.slice(0, 8)}-${operationId.slice(8, 12)}-${operationId.slice(12, 16)}-${operationId.slice(16, 20)}-${operationId.slice(20, 32)}`;
      const sessionId = isSecretaryThreadId(source.id) ? SECRETARY_THREAD_PREFIX + id : `edit-${id}`;
      if (this.deletedThreads.has(sessionId)) throw new Error('This edited chat is in Trash. Restore it to open it again.');
      if (this.editOperations.get(operationId) === sessionId) {
        if (!this.threads.has(sessionId)) await this.readSessions();
        if (!this.threads.has(sessionId)) throw new Error('Atelier could not open the saved edit. Reconnect and try again.');
        return sessionId;
      }
      const context = await expandLocalPromptContext(prompt, prompt, original.context, (reference, limit) => this.promptContext(reference, limit));
      await this.requireAccess();
      let inheritedModel = source.model;
      if (source.executor === 'kimi') {
        const session = (await this.engine.request('hoh/executor/access/get', { executor: source.executor, sessionId: threadId }))?.session;
        if (session?.executor !== source.executor || typeof session.model !== 'string' || !session.model) {
          throw new Error('The source chat’s executor or model is unavailable.');
        }
        inheritedModel = session.model;
      }
      const worktree = await this.inheritThreadWorktree(source, sessionId);
      this.creatingEditBranches.add(sessionId);
      let fork: SessionForkForEditResult;
      try {
        fork = await this.engine.request('session/fork-for-edit', {
          sessionId: threadId, messageId: original.engineId, targetSessionId: sessionId,
        });
        if (fork?.sessionId !== sessionId) throw new Error('Atelier could not verify the edited chat.');
      } catch (error) {
        // If a committed fork lost its receipt, the same deterministic destination can be
        // looked up explicitly. Opening it does not send anything to a provider.
        const inventory = await this.engine.request('session/list', { sessionId }).catch(() => undefined);
        if (!Array.isArray(inventory?.sessions) || !inventory.sessions.some((row: any) => row?.id === sessionId)) throw error;
        this.editOperations.set(operationId, sessionId);
        await this.readSessions();
        this.save();
        if (!this.threads.has(sessionId)) throw new Error('The edited chat was found. Reconnect and try opening it again.');
        return sessionId;
      } finally {
        this.creatingEditBranches.delete(sessionId);
      }
      const branch = new ThreadModel({
        id: sessionId, title: source.titleText() + ' (edited)', createdAt: this.now(),
        model: source.model, mode: 'confirm', executor: source.executor,
        projectId: source.projectId, interactionMode: source.interactionMode,
      });
      branch.cwd = source.cwd;
      branch.worktree = worktree;
      branch.pluginCreator = source.pluginCreator;
      branch.pluginAuthoringPrefixes = this.pluginAuthoringPrefixes;
      this.threads.set(sessionId, branch);
      this.resumedSessions.add(sessionId);
      this.editOperations.set(operationId, sessionId);
      this.homes.set(sessionId, branch.projectId);
      this.interactions.set(sessionId, branch.interactionMode);
      this.titles.set(sessionId, branch.title);
      this.save();
      let sending = false;
      try {
        const bound = await this.engine.request('hoh/executor/access/get', { executor: branch.executor, sessionId });
        if (bound?.session?.executor !== source.executor || bound?.session?.model !== inheritedModel) {
          throw new Error('The edit was opened with a different executor or model.');
        }
        const journal = this.journalFor(branch);
        await this.replayJournal(branch, journal);
        branch.settleUnfinished(this.now());
        branch.loaded = true;
        await this.applyMode(branch, runtimeModeOf(source.mode));
        if (branch.executor === 'kimi') this.setThreadModel(branch, source.model, source.options, true);
        else this.setLevel(branch, source.options);
        sending = true;
        await this.send(branch, stopGeneration, 'msg-' + sessionId, prompt, [], branch.interactionMode, undefined, {
          blocks: fork.attachments, shown: original.attachments, authoringPrefix: original.authoringPrefix, context,
        });
      } catch (error) {
        const { code } = hostFailure(error);
        this.save();
        this.flush();
        if (sending && (code === 'connecting' || code === 'reconnecting' || code === 'connection-interrupted' || code === 'failed' || code === 'request-timeout')) {
          throw new Error('The edited chat may already contain this message. Retry to open that same chat and check its status.');
        }
        throw new Error(`${errorText(error)} Retry to open the saved edit.`);
      }
      this.save();
      this.flush();
      return sessionId;
    });
  }

  /**
   * Send the staged attachments and prompt. The engine admits the bytes to its attachment store
   * before giving the prompt to the selected harness.
   */
  private async send(thread: ThreadModel, stopGeneration: number, messageId: string, text: string, attachments: unknown = [], interactionMode?: T3InteractionMode, context?: { records?: unknown }, edit?: PreparedMessageEdit, selection: { model: string; options?: ThreadModel['options'] } = { model: thread.model, options: thread.options }, freshContext = false, lan?: AbortSignal, grant?: string) {
    if (!thread.builtin) await this.requireAccess();
    if (!this.sessionAccessKnown.has(thread.id)) await this.notificationAccess.get(thread.id);
    if ((this.threadStopGenerations.get(thread) ?? 0) > stopGeneration) {
      throw new Error('The prompt was cancelled before sending.');
    }
    return this.submitPrompt(thread, stopGeneration, messageId, text, attachments, interactionMode, context, edit, selection, freshContext, lan, grant);
  }

  private async promptContext(reference: ChatContextReference, limit: number) {
    const ref = reference.kind === 'thread' ? reference : reference.citation;
    if (ref.environmentId !== HOH_ENVIRONMENT_ID) throw new Error('Choose a chat on this Atelier instance to attach it.');
    const source = this.threads.get(ref.threadId);
    if (!source || this.deletingThreads.has(ref.threadId)) throw new Error('The attached chat is unavailable.');
    const journal = this.journalFor(source);
    if (!journal.ready || !source.loaded) await this.replayJournal(source, journal);
    if (!this.currentJournal(source, journal) || this.deletingThreads.has(ref.threadId)) throw new Error('The attached chat changed while it was being read.');
    const excerpts = source.promptContextExcerpts(reference.kind === 'response' ? reference.citation.messageId : undefined, limit);
    if (!excerpts.length) throw new Error(reference.kind === 'response' ? 'The attached response is unavailable.' : 'The attached chat has no saved messages to include.');
    return { label: source.titleText(), excerpts };
  }

  private requireInteraction(executor: HohExecutor, interaction: unknown) {
    if (interaction !== 'plan') return;
    if (executor === 'codex' && this.discoveries.codex?.supportsPlanMode !== true) {
      throw new Error('This Codex App Server did not offer Plan mode. Check the provider and try again.');
    }
    if (isFullAccessExecutor(executor)) throw new Error(FULL_ACCESS_LABELS[executor] + ' does not support Plan mode in Atelier.');
  }

  private requireFreshContext(thread: ThreadModel) {
    requirePromptBinding(thread);
    if (thread.builtin || (thread.executor !== 'codex' && thread.executor !== 'claude')
      || this.discoveries[thread.executor]?.supportsFreshContext !== true) {
      throw new Error('This conversation’s executor does not support Fresh context.');
    }
  }

  private async encodePromptUploads(uploads: ReturnType<HohHost['keptAttachments']>, records: readonly any[]) {
    const shown: ShownAttachment[] = [];
    const encoded = [];
    for (const { kept, pastedText } of uploads) {
      const { id, name, mimeType, sizeBytes, type } = kept;
      const metadata = { id, name, mimeType, sizeBytes };
      if (kept.type === 'image') {
        this.previewUrl(kept);
        this.sentPreviewIds.add(id);
        shown.push({ type: 'image', ...metadata });
        encoded.push({ type, name, mimeType, data: kept.data });
      } else {
        const record = records.find(record => record?.kind === 'file' && record.attachmentId === id);
        const contextId = typeof record?.contextId === 'string' && attachmentIdPattern.test(record.contextId) ? record.contextId : undefined;
        shown.push({ type: 'file', ...metadata, contextId, ...(pastedText ? { source: { _tag: 'pasted-text' } } : {}) });
        encoded.push({
          type, name, data: base64Of(new Uint8Array(await kept.blob.arrayBuffer())),
          display: { id, mimeType, pastedText, ...(contextId ? { contextId } : {}) },
        });
        if (!this.filePreviews.has(id)) this.cacheFilePreview(id, kept.blob, mimeType);
      }
    }
    return { shown, encoded };
  }

  private async editQueuedMessage(thread: ThreadModel, command: Record<string, any>) {
    const queued = thread.queuedMessage(String(command.runId ?? ''));
    if (!queued || !this.home.canEditQueuedMessage(thread.id, command.runId)) {
      throw new Error('This message has already started or is no longer queued.');
    }
    const { message, engineId, savedAttachments } = queued;
    const previous = message.attachments ?? [];
    const requested = command.attachments === undefined ? previous : command.attachments;
    if (!Array.isArray(requested) || requested.length > MAX_ATTACHMENTS) {
      throw new Error(`You can attach up to ${MAX_ATTACHMENTS} files per message.`);
    }
    const attempt = this.sendAttempts.get(message.id);
    const blocks = attempt?.request?.contentBlocks;
    const savedBlocks = savedAttachments?.map(entry => entry.block)
      ?? (Array.isArray(blocks) ? blocks.filter(block => block?.type === 'image' || block?.type === 'file') : []);
    const oldById = new Map(previous.map((attachment, index) => [attachment.id, { attachment, block: savedBlocks[index] }]));
    const uploads = this.keptAttachments(requested.filter(attachment => !oldById.has(attachment?.id)));
    const context = command.context ?? { records: message.context };
    const records = Array.isArray(context.records) ? context.records : [];
    const { shown, encoded } = await this.encodePromptUploads(uploads, records);
    const byId = new Map(oldById);
    shown.forEach((attachment, index) => byId.set(attachment.id, { attachment, block: encoded[index] }));
    const used = new Set<string>();
    const selected = requested.map(attachment => {
      const current = byId.get(attachment?.id);
      if (!current?.block || current.block.type !== attachment?.type) {
        throw new Error(`Attach ${String(attachment?.name ?? 'the file')} again before saving this message.`);
      }
      if (used.has(current.attachment.id)) throw new Error('An attachment may appear only once in a message.');
      used.add(current.attachment.id);
      return current;
    });
    const displayedAttachments = selected.map(({ attachment }) => attachment);
    const imageIds = displayedAttachments.filter(attachment => attachment.type === 'image').map(attachment => attachment.id);
    const total = (type: 'file' | 'image') => displayedAttachments.filter(attachment => attachment.type === type)
      .reduce((bytes, attachment) => bytes + attachment.sizeBytes, 0);
    if (total('image') > MAX_TOTAL_IMAGE_BYTES || total('file') > MAX_TOTAL_FILE_BYTES) {
      throw new Error('Files and images can total up to 80 MiB each per message.');
    }
    const value = typeof command.text === 'string' ? command.text : '';
    const userText = stripAttachedImageReferences(value, imageIds, context);
    const expanded = await expandLocalPromptContext(userText, value, records, (reference, limit) => this.promptContext(reference, limit));
    const folder = folderPath(thread.cwd) || (thread.projectId === HOH_PROJECT_ID ? this.workspaceRoot : '');
    const text = (this.secretaryContexts.get(thread.id)?.prefix ?? '') + skillsAsCommands(
      expanded.text, this.skillsByFolder.get(`${thread.executor}\0${folder}`) ?? new Set(), thread.executor,
    );
    const contentBlocks = [...selected.map(({ block }) => block), ...(text ? [{ type: 'text', text }] : [])];
    if (!contentBlocks.length) throw new Error('Enter a message or attach a file.');
    if (this.threads.get(thread.id) !== thread || !this.home.canEditQueuedMessage(thread.id, command.runId)) {
      throw new Error('This message has already started or is no longer queued.');
    }
    await this.ensureSessionResumed(thread.id, true);
    const result = await this.engine.request('session/queue/edit', {
      sessionId: thread.id, messageId: engineId, commandId: command.commandId,
      displayedText: value, contentBlocks, ...(expanded.presentation ? { promptPresentation: expanded.presentation } : {}),
    });
    if (result?.updated !== true) throw new Error('This message has already started or is no longer queued.');
    if (attempt?.request && this.sendAttempts.get(message.id) === attempt) {
      attempt.text = value;
      attempt.hasAttachments = displayedAttachments.length > 0;
      const { promptPresentation: _old, ...request } = attempt.request;
      attempt.request = { ...request, contentBlocks, ...(expanded.presentation ? { promptPresentation: expanded.presentation } : {}) };
      this.saveSendAttempts();
    }
    for (const { kept } of uploads) {
      this.sentPreviewIds.add(kept.id);
      this.uploads.delete(kept.id);
    }
    thread.updateEditedMessage(message.id, value, displayedAttachments, expanded.presentation?.records, this.now());
    this.changed(thread.id);
  }

  private async submitPrompt(thread: ThreadModel, stopGeneration: number, messageId: string, text: string, attachments: unknown, interactionMode?: T3InteractionMode, context?: { records?: unknown }, edit?: PreparedMessageEdit, selection: { model: string; options?: ThreadModel['options'] } = { model: thread.model, options: thread.options }, freshContext = false, lan?: AbortSignal, grant?: string) {
    if (this.deletingThreads.has(thread.id) || this.deletedThreads.has(thread.id) || this.threads.get(thread.id) !== thread)
      throw new Error('This chat is being deleted or was deleted.');
    this.requireWorktreeAvailable(thread.worktree);
    requirePromptBinding(thread);
    const requestedInteraction = interactionMode ?? thread.interactionMode;
    this.requireInteraction(thread.executor, requestedInteraction);
    const uploads = this.keptAttachments(attachments);
    const imageIds = uploads.flatMap(({ kept }) => kept.type === 'image' ? [kept.id] : []);
    const records = Array.isArray(context?.records) ? context.records : [];
    const { shown, encoded } = await this.encodePromptUploads(uploads, records);
    if (this.deletingThreads.has(thread.id) || this.deletedThreads.has(thread.id) || this.threads.get(thread.id) !== thread)
      throw new Error('This chat is being deleted or was deleted.');
    const userText = stripAttachedImageReferences(text, imageIds, context);
    const expanded = edit?.context ?? await expandLocalPromptContext(userText, text, context?.records, (reference, limit) => this.promptContext(reference, limit));
    if (thread.worktree) await this.requireThreadWorktree(thread);
    lan?.throwIfAborted();
    if (this.deletingThreads.has(thread.id) || this.threads.get(thread.id) !== thread) throw new Error('This chat is no longer available.');
    if ((this.threadStopGenerations.get(thread) ?? 0) > stopGeneration) throw new Error('The prompt was cancelled before sending.');
    const titleInput = !edit && thread.automaticTitlePending && this.canApplyEngineTitle(thread)
      ? titleSource(userText) : '';
    const firstPrompt = !thread.hasAcceptedPrompt();
    if (titleInput && this.autoTitlesEnabled && !thread.savedChatTitleKind && firstPrompt
      && /^(?:new chat|new thread)?$/i.test(thread.title.trim())) {
      thread.title = openingChatTitle(titleInput);
    }
    const openingTitle = edit ? undefined : this.persistOpeningChatTitle(thread);
    const commandFolder = folderPath(thread.cwd) || (thread.projectId === HOH_PROJECT_ID ? this.workspaceRoot : '');
    const brief = this.voiceListener && !thread.pluginCreator && !isSecretaryThreadId(thread.id) &&
      !edit && !/^\s*[/\$]/.test(expanded.text) && !this.pluginAuthoringPrefixes.some(prefix => expanded.text.startsWith(prefix))
      ? this.voiceBrief : '';
    const prompt = brief + (grant ? computerBrief(grant) : '') + (edit?.authoringPrefix ?? this.secretaryContexts.get(thread.id)?.prefix ?? '') + skillsAsCommands(
      expanded.text,
      this.skillsByFolder.get(`${thread.executor}\0${commandFolder}`) ?? new Set(),
      thread.executor,
    );
    const sentAt = this.now();
    const dispositionAtSend = this.homeDispositions.get(thread.id);
    const organization = thread.organization;
    const wake: Partial<ThreadOrganization> = {};
    if (organization.lastVisitedAt === null) wake.lastVisitedAt = sentAt - 1;
    if (organization.settledOverride !== null) {
      wake.settledOverride = null;
      wake.settledAt = null;
      if (organization.settledOverride === 'settled') wake.unsettledAt = sentAt;
    }
    if (organization.snoozedUntil !== null) {
      wake.snoozedUntil = null;
      wake.snoozedAt = null;
    }
    if (Object.keys(wake).length) {
      try { this.threadMetadata.update(thread.id, wake); } catch { /* Sending still works without window storage. */ }
      thread.applyOrganization(wake);
    }
    this.homePrompts.add(thread.id);
    thread.sendLocal(messageId, text, sentAt, edit?.shown ?? shown, prompt, edit === undefined, expanded.presentation?.records, freshContext);
    const kimi = thread.executor === 'kimi';
    if (kimi) thread.markKimiPromptPending(messageId, sentAt);
    this.changed(thread.id);
    const contentBlocks = [
      ...(edit?.blocks ?? []),
      ...encoded,
      ...(prompt || !(edit?.blocks.length || uploads.length) ? [{ type: 'text', text: prompt }] : []),
    ];
    const projectId = thread.projectId;
    const validMemoryProject = projectId.trim() === projectId && projectId.length > 0
      && !/\p{Cc}/u.test(projectId) && new TextEncoder().encode(projectId).byteLength <= 128;
    const memoryScope = thread.pluginCreator || isSecretaryThreadId(thread.id) || edit?.authoringPrefix !== undefined
      ? undefined
      : projectId === HOH_PROJECT_ID ? {} : validMemoryProject ? { projectId } : undefined;
    const processGeneration = this.accessProcessGeneration;
    // session/prompt deduplicates a supplied messageId against the durable journal and rejects
    // changed content. That makes explicit retry safe for Kimi too, without an automatic resend.
    const retryable = edit === undefined;
    try {
      const assistant = thread.executor === 'codex' && assistantId(thread.id);
      const effort = assistant ? 'low' : thread.executor === 'claude' ? effortOf(selection.model, selection.options) : codexEffortOf(selection.options);
      const serviceTier = assistant ? 'ultrafast' : thread.executor === 'codex' ? codexServiceTierOf(selection.options) : null;
      const request = {
        sessionId: thread.id,
        ...(retryable ? { messageId } : {}),
        contentBlocks,
        ...(expanded.presentation ? { promptPresentation: expanded.presentation } : {}),
        ...(freshContext ? { freshContext: true } : {}),
        ...(memoryScope === undefined ? {} : { memoryScope }),
        ...(!thread.builtin ? { executorModel: assistant ? assistantModel : selection.model } : {}),
        hohStopGeneration: { source: this.kimiPromptSource, generation: stopGeneration, runId: `run-${messageId}` },
        interactionMode: requestedInteraction,
        ...(kimi ? {
          kimiStopGeneration: { source: this.kimiPromptSource, generation: this.threadStopGenerations.get(thread) ?? 0 },
        } : {}),
        ...effortParam(effort),
        ...(serviceTier ? { serviceTier } : {}),
      };
      if (retryable) {
        this.sendAttempts.set(messageId, { threadId: thread.id, messageId, text, request, executor: thread.executor,
          hasAttachments: uploads.length > 0, pending: true, visible: false });
        this.saveSendAttempts();
      }
      const result = await this.engine.request('session/prompt', request);
      if (retryable) {
        if (result?.messageId !== messageId) throw new Error('The engine did not confirm the original message ID.');
        const attempt = this.sendAttempts.get(messageId);
        if (attempt && !kimi && !thread.builtin && (thread.isQueuedMessage(messageId)
          || this.reconnectingQueues.get(thread)?.has(messageId)
          || (processGeneration !== this.accessProcessGeneration && attempt.visible))) {
          attempt.pending = false;
        } else this.forgetSendAttempt(messageId);
      }
      this.homePrompts.delete(thread.id);
      this.failedHomePrompts.delete(thread.id);
      for (const { kept } of uploads) {
        this.sentPreviewIds.add(kept.id);
        this.uploads.delete(kept.id);
      }
      if (kimi && typeof result?.messageId === 'string' && !thread.receipt(result.messageId, messageId)) {
        this.changed(thread.id);
        return;
      }
      if (kimi && typeof result?.messageId === 'string') thread.clearKimiPromptUnconfirmed(messageId);
      const disposition = this.homeDispositions.get(thread.id);
      const stoppedDuringSend = kimi && disposition?.stopped && disposition !== dispositionAtSend;
      if (!stoppedDuringSend && this.homeDispositions.delete(thread.id)) this.save();
      if (typeof result?.messageId === 'string') {
        if (!kimi) thread.receipt(result.messageId, messageId);
        if (thread.hasJournalQueuedMessage(result.messageId)) this.forgetSendAttempt(messageId);
        if (thread.isQueuedMessage(messageId)) this.changed(thread.id);
        const startedAt = thread.promptTime(messageId);
        if (startedAt !== undefined) {
          try {
            const metadata = this.threadMetadata.get(thread.id);
            this.threadMetadata.update(thread.id, { promptTimes: { ...metadata.promptTimes, [result.messageId]: startedAt } });
          } catch { /* the engine history remains usable if window storage is unavailable */ }
        }
      }
    } catch (error) {
      this.homePrompts.delete(thread.id);
      if (retryable) {
        if (thread.hasJournalMessage(messageId)) {
          this.forgetSendAttempt(messageId);
          return;
        }
        const attempt = this.sendAttempts.get(messageId);
        if (attempt) {
          if ((this.threadStopGenerations.get(thread) ?? 0) > stopGeneration) this.forgetSendAttempt(messageId);
          else {
            this.recordFailedSend(attempt, error);
            this.homeChanged();
          }
        }
      }
      if (kimi) {
        if (thread.hasKimiPromptEcho(messageId)) return;
        const { code, message } = hostFailure(error);
        if ((this.threadStopGenerations.get(thread) ?? 0) > stopGeneration
          && (code === 'refused' || message === 'The prompt was cancelled before admission')) {
          thread.discardKimiPrompt(messageId);
          this.changed(thread.id);
          return;
        }
        const engineChanged = processGeneration !== this.accessProcessGeneration;
        if (engineChanged || code === 'connecting' || code === 'reconnecting' || code === 'connection-interrupted' || code === 'request-timeout') {
          const sends = this.kimiUnconfirmedSends.get(thread) ?? new Map<string, unknown>();
          sends.set(messageId, error);
          this.kimiUnconfirmedSends.set(thread, sends);
          this.kimiHistoryRecovery.add(thread);
          thread.markKimiPromptUnconfirmed(messageId, this.now());
          this.changed(thread.id);
          this.flush();
          void this.recoverKimiHistory(thread);
          return;
        }
        thread.clearKimiPromptUnconfirmed(messageId);
      }
      if (this.homeDispositions.has(thread.id)) this.failedHomePrompts.add(thread.id);
      thread.sendFailed(messageId, this.now(), error);
      this.changed(thread.id);
      throw error;
    }
    void openingTitle?.then(saved => {
      if (!saved) void this.persistOpeningChatTitle(thread);
    });
    if (!thread.automaticTitlePending || !supportsHarnessTitle(thread.executor)) return;
    if (firstPrompt && titleInput && !this.autoTitlesEnabled && !this.titleRequests.has(thread.id) && this.canApplyAutomaticTitle(thread)) {
      const title = thread.title.trim();
      if (title && !/^(?:new chat|new thread)$/i.test(title) && !(thread.sideChat && title === SIDE_CHAT_PLACEHOLDER)) {
        void this.persistChatTitle(thread, { kind: 'automatic', title }).catch(() => {});
      }
    }
    if (thread.automaticTitlePending) this.save();
  }

  private recordFailedSend(attempt: SendAttempt, error: unknown) {
    attempt.pending = false;
    attempt.visible = true;
    attempt.failureCode = hostFailure(error).code === SESSION_WRITE_LEASE_UNAVAILABLE ? SESSION_WRITE_LEASE_UNAVAILABLE : undefined;
    this.saveSendAttempts();
  }

  private saveSendAttempts() {
    try {
      this.storage?.setItem(SEND_ATTEMPTS_KEY, JSON.stringify([...this.sendAttempts.values()].map(({ hasAttachments, request, ...attempt }) => ({
        ...attempt, hasAttachments, ...(!hasAttachments && request ? { request } : {}),
      }))));
      return true;
    } catch {
      this.announceStorageWarning('Atelier could not save pending messages for recovery after reopening the window.');
      return false;
    }
  }

  private forgetSendAttempt(messageId: string) {
    if (!this.sendAttempts.delete(messageId)) return;
    this.saveSendAttempts();
    this.homeChanged();
  }

  private clearCancelledSendAttempts(threadId: string, event: { type?: string; data?: any } | undefined) {
    if (event?.type !== 'plugin:external-harness/inbox-cancelled' && event?.type !== 'plugin:external-harness/kimi-inbox-cancelled') return;
    if (!Array.isArray(event.data?.messageIds)) return;
    for (const id of event.data.messageIds) {
      if (typeof id === 'string' && this.sendAttempts.get(id)?.threadId === threadId) this.forgetSendAttempt(id);
    }
  }

  private async retrySend(threadId: string, messageId: string) {
    const attempt = this.sendAttempts.get(messageId);
    if (!attempt || attempt.threadId !== threadId || attempt.pending) return;
    if (!attempt.request) throw new Error('The original pictures are unavailable after restart.');
    const stopGeneration = this.stopGeneration;
    attempt.pending = true;
    this.homeChanged();
    try {
      const thread = await this.loaded(threadId);
      if (!this.sessionAccessKnown.has(threadId)) await this.notificationAccess.get(threadId);
      if (!thread || thread.archivedAt !== null || thread.executor !== attempt.executor) throw new Error('Open the original chat before retrying.');
      if (!this.sendAttempts.has(messageId)) return;
      if (!thread.hasJournalMessage(messageId)) {
        const { interactionMode, effort, serviceTier, contentBlocks, executorModel, promptPresentation, freshContext, memoryScope } = attempt.request;
        if (!Array.isArray(contentBlocks)) throw new Error('The saved message could not be read.');
        if (!thread.builtin) await this.requireAccess();
        if (thread.worktree) await this.requireThreadWorktree(thread);
        if ((this.threadStopGenerations.get(thread) ?? 0) > stopGeneration) {
          this.forgetSendAttempt(messageId);
          return;
        }
        requirePromptBinding(thread);
        if (freshContext === true) this.requireFreshContext(thread);
        const generation = this.accessProcessGeneration;
        thread.prepareSendRetry(messageId);
        const result = await this.engine.request('session/prompt', {
          sessionId: threadId, messageId, contentBlocks, interactionMode, effort, serviceTier,
          ...(promptPresentation ? { promptPresentation } : {}),
          ...(freshContext === true ? { freshContext: true } : {}),
          ...(memoryScope === undefined ? {} : { memoryScope }),
          ...(typeof thread.model === 'string' && thread.model.length > 0 ? { executorModel: thread.model }
            : typeof executorModel === 'string' ? { executorModel } : {}),
          ...(attempt.executor === 'kimi' ? {
            kimiStopGeneration: { source: this.kimiPromptSource, generation: this.threadStopGenerations.get(thread) ?? 0 },
          } : {}),
          hohStopGeneration: { source: this.kimiPromptSource, generation: stopGeneration, runId: `run-${messageId}` },
        });
        if (result?.messageId !== messageId) throw new Error('Atelier could not confirm delivery. Try again when the engine is ready.');
        if (generation !== this.accessProcessGeneration) throw new Error('The engine changed while retrying. Check this chat before trying again.');
        if (this.sendAttempts.get(messageId) === attempt && thread.restoreQueuedMessage(messageId, this.now())) {
          attempt.visible = false;
          this.saveSendAttempts();
          this.changed(threadId);
          return;
        }
      }
      this.forgetSendAttempt(messageId);
      this.changed(threadId);
    } catch (error) {
      if (this.sendAttempts.get(messageId) === attempt) this.recordFailedSend(attempt, error);
      throw error;
    } finally {
      attempt.pending = false;
      this.homeChanged();
      this.flush();
    }
  }

  private keptAttachments(attachments: unknown, scopedDraftKey?: string) {
    const list = Array.isArray(attachments) ? attachments : [];
    if (list.length > MAX_ATTACHMENTS) throw new Error(`You can attach up to ${MAX_ATTACHMENTS} files per message.`);
    const used = new Set<string>();
    let imageBytes = 0;
    let fileBytes = 0;
    return list.map((attachment: any) => {
      const kept = typeof attachment?.id === 'string' ? this.uploads.get(attachment.id) : undefined;
      if (!kept || kept.type !== attachment?.type || kept.questionDraftKey !== scopedDraftKey) throw new Error(`The attachment ${String(attachment?.name ?? '')} is no longer here. Attach it again.`);
      if (used.has(kept.id)) throw new Error('An attachment may appear only once in a message.');
      used.add(kept.id);
      if (kept.type === 'image') imageBytes += kept.sizeBytes;
      else fileBytes += kept.sizeBytes;
      if (imageBytes > MAX_TOTAL_IMAGE_BYTES) throw new Error('Images can total up to 80 MiB per message.');
      if (fileBytes > MAX_TOTAL_FILE_BYTES) throw new Error('File attachments can total up to 80 MiB per message.');
      return { kept, pastedText: kept.type === 'file' && attachment.source?._tag === 'pasted-text' };
    });
  }

  private keptSize() {
    let bytes = 0;
    for (const image of this.uploads.values()) bytes += image.sizeBytes;
    for (const slot of this.slots.values()) bytes += slot.sizeBytes;
    return { count: this.uploads.size + this.slots.size, bytes };
  }

  /** Issue a one-use upload address for the declared type and size. */
  private createUploadUrl(payload: Record<string, any>) {
    const now = this.now();
    for (const [id, slot] of this.slots) if (slot.expiresAt <= now) this.slots.delete(id);
    const minted = uploadSlot(payload, this.keptSize(), now + UPLOAD_TTL_MS);
    if ('error' in minted) throw new RpcFailure({ _tag: 'EnvironmentAuthorizationError', message: minted.error, requiredScope: 'orchestration:operate' });
    const scopedDraftKey = payload.questionDraftKey;
    if (scopedDraftKey !== undefined && ![...this.questions.values()].some(question =>
      this.questionsWithAttachments.has(question) && question.questions.some(item => questionDraftKey(question, item.id) === scopedDraftKey))) {
      throw new RpcFailure({ _tag: 'EnvironmentAuthorizationError', message: 'This question is no longer waiting for attachments.', requiredScope: 'orchestration:operate' });
    }
    const prefix = minted.slot.type === 'file' ? 'file-' : 'img-';
    const attachmentId = prefix + (globalThis.crypto?.randomUUID?.() ?? `${now.toString(36)}-${++this.uploadSequence}`);
    this.slots.set(attachmentId, { ...minted.slot, questionDraftKey: scopedDraftKey });
    return { attachmentId, relativeUrl: `/api/attachments/upload/${attachmentId}`, expiresAt: minted.slot.expiresAt };
  }

  /** Hold T3's local XMLHttpRequest upload until the message is sent. */
  async receiveUpload(pathname: string, contentType: string, body: unknown): Promise<{ status: number }> {
    const id = UPLOAD_PATH.exec(pathname)?.[1];
    const slot = id ? this.slots.get(id) : undefined;
    if (!id || !slot || slot.receiving || slot.expiresAt <= this.now()) return { status: 404 };
    const mime = (value: string) => value.split(';', 1)[0].trim().toLowerCase();
    if (mime(contentType) !== mime(slot.mimeType)) { this.slots.delete(id); return { status: 415 }; }
    const blob = body instanceof Blob ? body : null;
    if (!blob || blob.size !== slot.sizeBytes) { this.slots.delete(id); return { status: 400 }; }
    const { name, mimeType, sizeBytes, questionDraftKey } = slot;
    if (slot.type === 'file') {
      this.uploads.set(id, { type: 'file', id, name, mimeType, sizeBytes, blob, questionDraftKey });
    } else {
      slot.receiving = true;
      try {
        const bytes = new Uint8Array(await blob.arrayBuffer());
        if (this.slots.get(id) !== slot) return { status: 404 };
        if (bytes.length !== sizeBytes) return { status: 400 };
        this.uploads.set(id, { type: 'image', id, name, mimeType, sizeBytes, data: base64Of(bytes), questionDraftKey });
      } finally {
        if (this.slots.get(id) === slot) this.slots.delete(id);
      }
    }
    this.slots.delete(id);
    return { status: 204 };
  }

  /** T3's `assets.persistChatAttachments`: pictures checked as T3's server checks them, kept here until sent. */
  private persistAttachments(payload: Record<string, any>) {
    const read = readUploads(payload.attachments, () => 'img-' + (globalThis.crypto?.randomUUID?.() ?? `${this.now().toString(36)}-${this.uploads.size}`));
    if ('error' in read) throw new RpcFailure({ _tag: 'PersistChatAttachmentsError', message: read.error });
    for (const image of read.images) this.uploads.set(image.id, image);
    return { attachments: read.images.map(({ data: _data, ...shown }) => shown) };
  }

  /**
   * Quick Open and `@` search project and attached-worktree paths through the engine.
   * "No project" gives an empty list; an engine search failure stays an error.
   */
  private async searchEntries(payload: Record<string, any>) {
    await this.start();
    const empty = { entries: [], truncated: false };
    const cwd = folderPath(payload.cwd);
    if (!cwd || (!this.folderAt(cwd) && !this.attachedProjectCheckout(cwd))) return empty;
    const limit = Math.min(Math.max(Math.trunc(Number(payload.limit) || 1), 1), 200);
    const query = typeof payload.query === 'string' ? payload.query.trim().slice(0, 256) : '';
    try { return searchAnswer(await this.engine.request('hoh/workspace/entries', { cwd, query, limit }), payload.kind, payload.imageOnly); }
    catch (error) {
      throw new RpcFailure({
        _tag: 'ProjectSearchEntriesError',
        message: errorText(error),
      });
    }
  }

  /**
   * T3's workspace snapshot of the composer's folder: the selected harness's commands and skills, read without a turn.
   * "No project" whose folder is not known here yet is asked without a folder: the engine answers for its default one,
   * unless that is its own data (the desktop) — then Claude is asked once a chat names the folder.
   */
  private async workspaceSnapshot(cwd: string, executor: HohExecutor) {
    try {
      const noProject = !this.folderAt(cwd) && folderPath(cwd) === this.workspaceRoot && !this.workspaceKnown;
      const found = await this.engine.request('hoh/executor/commands', noProject ? { executor } : { executor, cwd });
      const snapshot = workspaceSnapshot(cwd, this.iso(), found, executor);
      const skills = new Set(snapshot.skills.map(skill => skill.name));
      for (const folder of [folderPath(cwd), folderPath(found?.cwd)]) if (folder) this.skillsByFolder.set(`${executor}\0${folder}`, skills);
      if (noProject) this.setWorkspaceRoot(found?.cwd);
      return snapshot;
    } catch {
      // The executor could not be asked here (not installed, signed out, a folder with no conversation yet): T3 asks again later.
      const checkedAt = this.iso();
      const slashCommands = executor === 'codex' ? codexProvider(null, checkedAt).slashCommands : [];
      return { cwd, checkedAt, slashCommands, skills: [], slashCommandsPending: true };
    }
  }

  private titleThreadAvailable(thread: ThreadModel) {
    return !this.stopped && this.threads.get(thread.id) === thread && !this.deletingThreads.has(thread.id)
      && thread.archivedAt === null && !isSecretaryThreadId(thread.id);
  }

  private canApplyAutomaticTitle(thread: ThreadModel) {
    return this.titleThreadAvailable(thread) && !thread.titleRegeneration && !this.threadMetadata.get(thread.id).title;
  }

  private canApplyEngineTitle(thread: ThreadModel) {
    return (thread.savedChatTitleKind === 'pending' || !thread.savedChatTitleKind && !this.titles.has(thread.id))
      && this.canApplyAutomaticTitle(thread);
  }

  private persistOpeningChatTitle(thread: ThreadModel): Promise<boolean> | undefined {
    if (!this.canApplyAutomaticTitle(thread)) return;
    const chatTitle: SessionChatTitle | undefined = thread.composerTitleSeed
      ? { kind: 'automatic', title: thread.composerTitleSeed }
      : thread.automaticTitlePending && !thread.savedChatTitleKind
        ? { kind: 'pending', title: thread.titleText() }
        : undefined;
    if (!chatTitle) return;
    return this.ensureSessionResumed(thread.id).then(() => {
      if (this.canApplyAutomaticTitle(thread)) return this.persistChatTitle(thread, chatTitle);
    }).then(() => true, () => false);
  }

  private stageSideChatTitleSeed(thread: ThreadModel, seed: unknown) {
    if (supportsHarnessTitle(thread.executor) || !thread.sideChat || !thread.automaticTitlePending
      || !this.canApplyAutomaticTitle(thread) || typeof seed !== 'string' || !seed.trim()) return;
    thread.composerTitleSeed ??= seed.trim();
    thread.title = thread.composerTitleSeed;
    this.changed(thread.id);
  }

  private async persistChatTitle(thread: ThreadModel, chatTitle: SessionChatTitle, cancellationId?: string, expectedSeq?: number): Promise<SessionChatTitleSetResult> {
    const processGeneration = this.accessProcessGeneration;
    const response: SessionChatTitleSetResult = await this.engine.request('session/chat-title/set', {
      sessionId: thread.id, chatTitle, ...(cancellationId === undefined ? {} : { cancellationId }),
      ...(expectedSeq === undefined ? {} : { expectedSeq }),
    });
    if (processGeneration !== this.accessProcessGeneration) throw new Error('The engine changed while saving the chat title.');
    if (!response?.chatTitle || !Number.isSafeInteger(response.seq)) throw new Error('Could not save the chat title.');
    this.applySavedChatTitle(thread, response.chatTitle, response.seq);
    return response;
  }

  private applyChatTitleEvent(thread: ThreadModel, event: ChatTitleEvent, legacy = false) {
    const title = event.data;
    if ((title?.sessionId === thread.id || (legacy && title?.sessionId === undefined))
      && typeof title?.title === 'string' && ['pending', 'automatic', 'manual'].includes(title.kind)
      && typeof event.seq === 'number' && Number.isSafeInteger(event.seq)) {
      this.applySavedChatTitle(thread, title, event.seq);
    }
  }

  private rememberConfirmedStop(thread: ThreadModel) {
    const stoppedOrdinal = thread.confirmedStopOrdinal();
    if (stoppedOrdinal === undefined) return false;
    const previous = this.homeDispositions.get(thread.id);
    if (previous?.turnOrdinal === stoppedOrdinal && (previous.state === 'done' || previous.stopped)) return false;
    this.homeDispositions.set(thread.id, { turnOrdinal: stoppedOrdinal, state: 'waiting', stopped: true });
    const runId = thread.stopRunId(stoppedOrdinal);
    if (runId) {
      const key = thread.id + ':' + runId;
      const timer = this.stopRequestTimers.get(key);
      if (timer) clearTimeout(timer);
      this.stopRequestTimers.delete(key);
    }
    this.save();
    return true;
  }

  private setSavedChatTitle(thread: ThreadModel, { kind, title }: SessionChatTitle) {
    if (!thread.savedChatTitleKind && (thread.automaticTitlePending || kind === 'pending')) {
      thread.pendingTitleBeforeJournal = kind === 'pending' ? title : thread.titleText();
    }
    thread.savedChatTitleKind = kind;
    thread.automaticTitlePending = kind === 'pending';
    thread.title = title;
  }

  private reconcileSavedChatTitle(thread: ThreadModel, chatTitle: SessionChatTitle, seq: number): boolean {
    if (seq <= thread.savedChatTitleSeq) return false;
    thread.savedChatTitleSeq = seq;
    this.setSavedChatTitle(thread, chatTitle);
    if (!this.applyLocalTitle(thread, this.threadMetadata.get(thread.id))
      && chatTitle.kind === 'pending' && thread.composerTitleSeed) {
      thread.title = thread.composerTitleSeed;
    }
    if (chatTitle.kind !== 'pending') thread.composerTitleSeed = undefined;
    return true;
  }

  private applySavedChatTitle(thread: ThreadModel, chatTitle: SessionChatTitle, seq: number) {
    if (this.stopped || this.threads.get(thread.id) !== thread || !this.reconcileSavedChatTitle(thread, chatTitle, seq)) return;
    this.save();
    this.changed(thread.id);
  }

  private async readSessionSummary(sessionId: string): Promise<SessionSummary | undefined> {
    const sessions: SessionSummary[] = (await this.engine.request('session/list', { sessionId }))?.sessions ?? [];
    return sessions.find(session => session.id === sessionId);
  }

  private async setManualTitle(thread: ThreadModel, title: string) {
    this.discardTitleRequest(thread.id);
    thread.titleRegeneration = null;
    const processGeneration = this.accessProcessGeneration;
    const current = () => !this.stopped && processGeneration === this.accessProcessGeneration
      && this.threads.get(thread.id) === thread && !this.deletingThreads.has(thread.id);
    if (!current()) throw new Error('This chat is unavailable for renaming.');
    const chatTitle = { kind: 'manual', title } as const;
    let response: SessionChatTitleSetResult;
    try {
      response = await this.persistChatTitle(thread, chatTitle);
    } catch (error) {
      if (hostFailure(error).code !== 'session-write-lease-unavailable' || !current()) throw error;
      const listed = await this.readSessionSummary(thread.id);
      if (!current() || listed?.chatTitleRead !== true) throw error;
      const titleBaseSeq = listed.chatTitleSeq ?? -1;
      if (listed.chatTitle && !(Number.isSafeInteger(titleBaseSeq) && titleBaseSeq >= 0)) throw error;
      this.applyListedTitle(thread, listed, false);
      if (thread.savedChatTitleKind === 'manual' && thread.savedChatTitleSeq > titleBaseSeq) {
        throw new Error('The chat title changed.');
      }
      const metadata = this.threadMetadata.update(thread.id, { title, titleBaseSeq });
      this.applyLocalTitle(thread, metadata);
      this.save();
      this.changed(thread.id);
      return;
    }
    if (current() && response.applied && response.seq === thread.savedChatTitleSeq && response.chatTitle.title === title
      && thread.title !== title && this.threadMetadata.get(thread.id).titleBaseSeq !== undefined) {
      this.threadMetadata.update(thread.id, { title: undefined, titleBaseSeq: undefined });
      this.setSavedChatTitle(thread, response.chatTitle);
      this.save();
      this.changed(thread.id);
    }
  }

  private async cancelExecutorTitle(cancellationId: string) {
    const response = await this.engine.request('hoh/executor/title/cancel', { cancellationId });
    if (response?.cancelled !== true) throw new Error('The title cancellation was not confirmed.');
  }

  private discardTitleRequest(threadId: string, cancelAutomatic = false) {
    const request = this.titleRequests.get(threadId);
    this.titleRequests.delete(threadId);
    request?.waiting?.wake();
    if (request && (!request.automatic || cancelAutomatic)) {
      const cancellation = this.cancelExecutorTitle(request.cancellationId);
      void cancellation.catch(() => {});
      return cancellation;
    }
  }

  private async cancelAutomaticTitleRequests() {
    if (this.automaticTitleCancellation) return this.automaticTitleCancellation;
    const cancellationId = this.automaticTitleCancellationId;
    if (!cancellationId) return;
    for (const [id, request] of this.titleRequests) if (request.automatic) this.titleRequests.delete(id);
    const cancellation = this.cancelExecutorTitle(cancellationId).then(() => {
      if (!this.autoTitlesEnabled) this.storage?.setItem(CHAT_TITLE_SETTINGS_KEY, 'false');
      this.automaticTitleCancellationId = undefined;
      if (!this.autoTitlesEnabled) for (const listener of this.titleSettingListeners) listener();
    }).finally(() => { this.automaticTitleCancellation = undefined; });
    this.automaticTitleCancellation = cancellation;
    return cancellation;
  }

  private maybeGenerateAutomaticTitle(thread: ThreadModel) {
    if (thread.latestTitleCompletionSeq < 0 || !this.resumedSessions.has(thread.id) || !this.autoTitlesEnabled
      || !thread.automaticTitlePending || this.titleRequests.has(thread.id)
      || !this.canApplyEngineTitle(thread)
      || (!thread.builtin && (!thread.bindingKnown || !supportsHarnessTitle(thread.executor)))) return;
    const context = thread.titleContext(thread.latestTitleCompletionSeq);
    if (!context.some(message => message.role === 'user')) return;
    void this.generateTitle(thread, true, context).catch(() => {});
  }

  private armTitleRegeneration(thread: ThreadModel, requestId?: string): Promise<string> {
    if (requestId !== undefined && !requestId.trim()) throw new Error('Invalid chat title request.');
    if (thread.archivedAt !== null) throw new Error('This chat is archived.');
    if (!this.titleThreadAvailable(thread)) throw new Error('This chat is unavailable for title generation.');
    if (requestId !== undefined && thread.lastTitleRegeneration?.requestId === requestId) {
      return Promise.resolve(thread.titleText());
    }
    const pending = this.titleRequests.get(thread.id);
    if (pending && !pending.automatic) {
      if (requestId !== undefined && thread.titleRegeneration?.requestId !== requestId) {
        throw new Error('A title request is already running for this chat.');
      }
      return pending.result;
    }
    thread.titleRegeneration = {
      requestId: requestId ?? (globalThis.crypto?.randomUUID?.() ?? `${this.now()}-${Math.random()}`),
      startedAt: this.iso(),
    };
    this.changed(thread.id);
    return this.generateTitle(thread, false);
  }

  private async requestGeneratedTitle(
    thread: ThreadModel, messages: readonly ChatTitleMessage[], cancellationId: string, current: () => boolean, baseline?: string,
  ): Promise<string | null> {
    if (!messages.length) return null;
    const photoOnly = isPhotoOnlyTitleContext(messages);
    if (photoOnly && !messages.some(message => message.role === 'assistant')) return null;
    const prompt = titleGenerationPrompt(messages, baseline);
    for (let attempt = 0; attempt < 2; attempt++) {
      const response = await this.engine.request('hoh/executor/title/generate', {
        executor: thread.builtin ? 'builtin' : thread.executor,
        sessionId: thread.id,
        prompt: attempt === 0 ? prompt : 'Your previous title was unusable. Return a specific 2–3 word title with no commentary.\n' + prompt,
        cancellationId,
      });
      if (response?.title === '') return null;
      const title = generatedTitleCandidate(response?.title);
      if (title) return title;
      if (typeof response?.title !== 'string' || !current()) break;
    }
    throw new Error('The harness did not return a valid chat title.');
  }

  private generateTitle(thread: ThreadModel, automatic: boolean, context?: readonly ChatTitleMessage[]): Promise<string> {
    const pending = this.titleRequests.get(thread.id);
    if (pending && (automatic || !pending.automatic)) return pending.result;
    const newCancellationId = () => globalThis.crypto?.randomUUID?.() ?? `${this.now()}-${Math.random()}`;
    const cancellationId = automatic
      ? `${this.automaticTitleCancellationId ??= newCancellationId()}/${newCancellationId()}`
      : newCancellationId();
    const regeneration = automatic ? null : thread.titleRegeneration;
    const titleCompletionSeq = thread.latestTitleCompletionSeq;
    let declinedRouteSeq: number | undefined;
    const processGeneration = this.accessProcessGeneration;
    const current = (): boolean => processGeneration === this.accessProcessGeneration
      && this.titleRequests.get(thread.id) === request && this.titleThreadAvailable(thread);
    let status: 'renamed' | 'unchanged' | 'failed' = 'unchanged';
    let message: string | undefined;
    const result: Promise<string> = Promise.resolve().then(async () => {
      if (!current()) throw new Error('The title request was superseded.');
      if (!automatic) {
        await this.loaded(thread.id, true);
        if (current() && !thread.bindingKnown && !thread.builtin) {
          await this.notificationAccess.get(thread.id)?.catch(() => {});
          // A notification's first lookup can fail or return before its binding is available.
          // Explicit naming must revalidate that cached unknown binding before giving up.
          if (current() && !thread.bindingKnown && !thread.builtin) await this.readSelectedBinding(thread, true);
        }
      }
      if (!current()) throw new Error('The title request was superseded.');
      if (!thread.bindingKnown && !thread.builtin) throw new Error('This chat is unavailable for title generation.');
      if (!thread.builtin && !supportsHarnessTitle(thread.executor)) {
        throw new Error('This chat title can be edited manually.');
      }
      let messages = context ?? thread.titleContext();
      const turn = automatic ? null : thread.activeTitleTurn();
      if (!messages.length && !turn) throw new ChatTitleContextUnavailable();
      if (!automatic) {
        await this.ensureSessionResumed(thread.id, true);
        if (!current()) throw new Error('The title request was superseded.');
        if (thread.savedChatTitleSeq < 0) {
          const listed = await this.readSessionSummary(thread.id);
          if (!current()) throw new Error('The title request was superseded.');
          if (listed && this.applyListedTitle(thread, listed, false)) {
            this.save();
            this.changed(thread.id);
          }
          if (thread.savedChatTitleSeq < 0 && (listed?.chatTitleRead !== true || listed.chatTitle)) {
            throw new Error('Could not read the saved chat title.');
          }
        }
      }
      const baseline = thread.titleText();
      const expectedSeq = !automatic && thread.savedChatTitleSeq >= 0 ? thread.savedChatTitleSeq : undefined;
      const generate = () => this.requestGeneratedTitle(thread, messages, cancellationId, current, automatic ? undefined : baseline);
      const routeSeq = thread.latestCodexTitleRouteSeq;
      const recentlyCompleted = routeSeq < 0 && thread.lastLiveTitleCompletionAt !== undefined
        && this.now() - thread.lastLiveTitleCompletionAt < CODEX_TITLE_ROUTE_WAIT_MS;
      let title = await generate().catch(async error => {
        if (hostFailure(error).code !== 'chat-title-route-unavailable') throw error;
        if (automatic) {
          declinedRouteSeq = routeSeq;
          return null;
        }
        if (thread.executor !== 'codex' || !current()) throw error;
        const canReceiveRoute = turn ? !turn.outcome || turn.outcome.reason === 'completed' : recentlyCompleted;
        if (canReceiveRoute && thread.latestCodexTitleRouteSeq === routeSeq) {
          // Let a route record from the active launch arrive even if its turn finishes first.
          await new Promise<void>(resolve => {
            const timeout = setTimeout(resolve, CODEX_TITLE_ROUTE_WAIT_MS);
            request.waiting = { for: 'route', wake: () => { clearTimeout(timeout); resolve(); } };
          });
          delete request.waiting;
        }
        if (!current() || thread.latestCodexTitleRouteSeq <= routeSeq) throw error;
        return generate();
      });
      if (title === null && turn) {
        // A screenshot can carry the subject of the user's request. The completed reply supplies it as text.
        if (current() && !turn.outcome && thread.activeTitleTurn() === turn) {
          await new Promise<void>(resolve => { request.waiting = { for: 'turn', wake: resolve }; });
          delete request.waiting;
        }
        if (this.titleRequests.get(thread.id) !== request) return thread.titleText();
        if (!current()) throw new Error('The title request was superseded.');
        if (turn.outcome?.reason === 'completed') {
          messages = thread.titleContext(turn.outcome.seq);
          title = await this.requestGeneratedTitle(thread, messages, cancellationId, current, baseline);
        }
      }
      if (title === null && isPhotoOnlyTitleContext(messages)) {
        title = this.hasSavedChatTitle(thread) ? baseline : photoChatFallbackTitle(messages);
      }
      if (title === null) throw new ChatTitleContextUnavailable();
      if (automatic) await this.ensureSessionResumed(thread.id);
      if (!current() || (automatic && (!this.autoTitlesEnabled || !thread.automaticTitlePending || !this.canApplyAutomaticTitle(thread)))) {
        throw new Error('The title request was superseded.');
      }
      if (title !== baseline || automatic && thread.automaticTitlePending) {
        const chatTitle: SessionChatTitle = { kind: automatic ? 'automatic' : 'manual', title };
        await this.persistChatTitle(thread, chatTitle, cancellationId, expectedSeq);
        if (!current()) throw new Error('The title request was superseded.');
        const saved = thread.titleText();
        if (saved === title && title !== baseline) status = 'renamed';
        return saved;
      }
      return title;
    }).catch(error => {
      if (regeneration && this.titleRequests.get(thread.id) !== request && hostFailure(error).code === 'chat-title-route-unavailable') {
        return thread.titleText();
      }
      status = 'failed';
      message = errorText(error);
      throw error;
    }).finally(() => {
      if (this.titleRequests.get(thread.id) !== request) return;
      const retry = automatic && status === 'failed' && current()
        && (thread.latestTitleCompletionSeq > titleCompletionSeq
          || declinedRouteSeq !== undefined && thread.latestCodexTitleRouteSeq > declinedRouteSeq);
      this.titleRequests.delete(thread.id);
      if (regeneration) {
        thread.titleRegeneration = null;
        thread.lastTitleRegeneration = { requestId: regeneration.requestId, status, completedAt: this.iso(), ...(message ? { message } : {}) };
        this.changed(thread.id);
      }
      this.flush();
      if (retry) this.maybeGenerateAutomaticTitle(thread);
    });
    const request: ChatTitleRequest = { automatic, cancellationId, result };
    this.titleRequests.set(thread.id, request);
    return result;
  }

  /** «Стоп»: the same cancel as the current window; the engine ends Claude and its commands. */
  private cancel(thread: ThreadModel, requestedRunId?: string, holdQueue = false) {
    const activeOrdinal = thread.stopRunOrdinal();
    const activeRunId = activeOrdinal === undefined ? undefined : thread.stopRunId(activeOrdinal);
    if (requestedRunId !== undefined && requestedRunId !== activeRunId) return Promise.resolve();
    // A Stop belongs to the turn shown when the person pressed it. Ignore a delayed
    // command once that turn has ended; it must never cancel the next turn in this chat.
    const pending = this.cancelInFlight.get(thread.id);
    if (pending) return pending;
    if (thread.hasPendingStopRequest()) return Promise.resolve();
    const stopAt = this.now();
    const generation = ++this.stopGeneration;
    this.threadStopGenerations.set(thread, generation);
    const engineRunId = activeOrdinal === undefined ? undefined : thread.engineStopRunId(activeOrdinal);
    const request = this.cancelSession(thread, stopAt, generation, engineRunId, holdQueue && !thread.builtin).finally(() => {
      if (this.cancelInFlight.get(thread.id) === request) this.cancelInFlight.delete(thread.id);
    });
    this.cancelInFlight.set(thread.id, request);
    return request;
  }

  private async cancelSession(thread: ThreadModel, stopAt: number, generation: number, runId?: string, holdQueue = false) {
    const kimi = thread.executor === 'kimi';
    const stoppedOrdinal = thread.stopRunOrdinal();
    const disposition = this.homeDispositions.get(thread.id);
    const replacedCrashDisposition = stoppedOrdinal !== undefined && disposition?.turnOrdinal === stoppedOrdinal && disposition.interrupted === true;
    if (stoppedOrdinal !== undefined) {
      thread.markStopTime(stopAt, stoppedOrdinal);
      const request = thread.requestStop(stopAt);
      if (request) {
        const key = thread.id + ':' + request.runId;
        const previous = this.stopRequestTimers.get(key);
        if (previous) clearTimeout(previous);
        const timer = setTimeout(() => {
          this.stopRequestTimers.delete(key);
          if (this.threads.get(thread.id) === thread && thread.markStopUnresponsive(request.runId, this.now())) this.changed(thread.id);
        }, 10_000);
        (timer as any).unref?.();
        this.stopRequestTimers.set(key, timer);
      }
      try {
        const metadata = this.threadMetadata.get(thread.id);
        this.threadMetadata.update(thread.id, { stopTimes: { ...metadata.stopTimes, [String(stoppedOrdinal)]: stopAt } });
      } catch { /* Engine history remains authoritative when storage is unavailable. */ }
      this.changed(thread.id);
      this.flush();
    }
    try {
      await this.engine.request('session/cancel', {
        sessionId: thread.id,
        ...(runId ? { hohStopGeneration: { source: this.kimiPromptSource, generation, runId, ...(holdQueue ? { holdQueue } : {}) } } : {}),
        ...(kimi ? { kimiStopGeneration: { source: this.kimiPromptSource, generation } } : {}),
      });
    } catch (error) {
      // Roll back only while this exact run remains active; a later confirmed end is authoritative.
      const rollback = thread.stopRunOrdinal() === stoppedOrdinal;
      if (!this.stopped && stoppedOrdinal !== undefined && rollback) {
        thread.clearStopTime(stoppedOrdinal);
        const runId = thread.stopRunId(stoppedOrdinal);
        if (runId) {
          const key = thread.id + ':' + runId;
          const timer = this.stopRequestTimers.get(key);
          if (timer) clearTimeout(timer);
          this.stopRequestTimers.delete(key);
          thread.clearStopRequest(runId, this.now());
        }
        try { const times = { ...this.threadMetadata.get(thread.id).stopTimes }; delete times[String(stoppedOrdinal)]; this.threadMetadata.update(thread.id, { stopTimes: times }); } catch { /* Storage is optional. */ }
        this.save();
        this.changed(thread.id);
        this.flush();
      }
      throw error;
    }
    // session/cancel acknowledges a request, not the end of a run. Keep this same run open
    // until its durable turn/end (or a live end notification) confirms the outcome.
    if (replacedCrashDisposition || stoppedOrdinal !== undefined) { this.changed(thread.id); this.flush(); }
  }

  private async forkThread(command: Record<string, any>) {
    const sourceId = typeof command.sourceThreadId === 'string' ? command.sourceThreadId : '';
    const targetId = typeof command.targetThreadId === 'string' ? command.targetThreadId : '';
    const side = command.sideChat === true && command.sourcePoint?.type === 'latest_stable';
    const runId = command.sideChat !== true && command.sourcePoint?.type === 'run' ? command.sourcePoint.runId : undefined;
    if (!side && (typeof runId !== 'string' || !runId)) throw new Error('Choose a completed response to fork from.');
    if (!targetId || targetId === sourceId || this.threads.has(targetId) || this.deletedThreads.has(targetId)
      || this.creatingEditBranches.has(targetId)) {
      throw new Error('This branch id is already in use.');
    }
    this.creatingEditBranches.add(targetId);
    let createdSideChat = false;
    try {
      const source = await this.loaded(sourceId);
      if (!source || !source.bindingKnown || source.builtin || source.sideChat || source.archivedAt !== null
        || this.deletingThreads.has(sourceId) || (side && source.userMessageCount() === 0)) {
        throw new Error(side ? 'Open a side chat from a started main conversation.' : 'The source chat is unavailable to fork.');
      }
      const turnEndSeq = side ? undefined : source.completedRunEndSeq(runId);
      if (!side && turnEndSeq === undefined) throw new Error('The selected completed response is unavailable.');
      const title = typeof command.title === 'string' && command.title.trim() ? command.title.trim()
        : side ? SIDE_CHAT_PLACEHOLDER : `${source.titleText()} fork`;
      await this.ensureSessionResumed(source.id, !side);
      const worktree = await this.inheritThreadWorktree(source, targetId);
      const sourceParams = { sessionId: source.id, targetSessionId: targetId };
      let sideChat: ThreadModel['sideChat'] = undefined;
      let recovered: SessionSummary | undefined;
      if (side) {
        const result = await this.engine.request('session/fork-side-chat', { ...sourceParams, includeActivePrompt: true });
        createdSideChat = result?.sessionId === targetId;
        sideChat = this.readSideChat({ parentSessionId: source.id, seedEndSeq: result?.seedEndSeq });
        if (!createdSideChat || !sideChat) throw new Error('The engine did not confirm the side chat.');
      } else {
        try {
          const result = await this.engine.request('session/fork-at-turn', { ...sourceParams, turnEndSeq, title });
          if (result?.sessionId !== targetId || result?.seedEndSeq !== Number(turnEndSeq) + 1) {
            throw new Error('The engine did not confirm the branch.');
          }
        } catch (error) {
          recovered = await this.readSessionSummary(targetId).catch(() => undefined);
          const origin = recovered?.forkOrigin;
          if (!origin || origin.parentSessionId !== source.id || origin.sourceTurnEndSeq !== turnEndSeq) throw error;
        }
        await this.ensureSessionResumed(targetId, true);
      }
      const child = new ThreadModel({
        id: targetId, title, automaticTitle: title === SIDE_CHAT_PLACEHOLDER ? true : undefined,
        createdAt: this.now(), model: source.model, executor: source.executor, mode: 'confirm', projectId: source.projectId,
      });
      child.sideChat = sideChat;
      child.pluginCreator = source.pluginCreator;
      if (!side) child.setForkOrigin(recovered?.forkOrigin ?? {
        parentSessionId: source.id, rootSessionId: source.forkOrigin?.rootSessionId ?? source.id,
        sourceTurnEndSeq: turnEndSeq,
      });
      if (recovered) this.applyListedTitle(child, recovered);
      child.cwd = source.cwd;
      child.worktree = worktree;
      if (worktree) await this.requireThreadWorktree(child);
      child.loaded = side;
      this.resumedSessions.add(targetId);
      await this.withSelectionMutation(async () => {
        await this.applyMode(child, runtimeModeOf(source.mode));
        const own = (await this.engine.request('hoh/executor/access/get', {
          executor: child.executor, sessionId: child.id,
        }))?.session;
        if (own?.executor !== source.executor || typeof own.model !== 'string' || own.runtimeMode !== child.mode) {
          throw new Error(side ? 'The side chat did not retain the main chat’s harness and permissions.' : 'The branch could not verify the source chat’s harness and permissions.');
        }
        child.model = own.model;
        this.setLevel(child, source.executor !== 'kimi' || child.model === source.model ? source.options : undefined);
      });
      if (sideChat) {
        try { this.threadMetadata.update(child.id, { sideChat }); } catch { /* Engine inventory also carries the lineage. */ }
      }
      this.homes.set(child.id, child.projectId);
      this.threads.set(child.id, child);
      void this.persistOpeningChatTitle(child);
      this.save();
      this.changed(child.id);
    } catch (error) {
      if (createdSideChat) {
        this.resumedSessions.delete(targetId);
        await this.engine.request('session/delete', { sessionId: targetId }).catch(() => {});
      }
      throw error;
    } finally {
      this.creatingEditBranches.delete(targetId);
    }
  }

  private async delegateTask(command: Record<string, any>, stopGeneration: number) {
    const { commandId, parentThreadId, parentRunId, parentNodeId, modelSelection, runtimeMode, workspaceStrategy } = command;
    const isolated = workspaceStrategy !== undefined;
    if (typeof commandId !== 'string' || !/^[a-zA-Z0-9._:-]{1,112}$/.test(commandId)
      || typeof parentThreadId !== 'string' || typeof parentRunId !== 'string' || typeof parentNodeId !== 'string'
      || command.createdBy !== 'user' || command.creationSource !== 'web' || command.completionWake !== undefined) {
      throw new Error('Delegate a task from a local chat.');
    }
    if (isolated && (workspaceStrategy?.type !== 'worktree' || workspaceStrategy.baseRef !== 'HEAD'
      || workspaceStrategy.branch !== undefined || workspaceStrategy.startFromOrigin === true)) {
      throw new Error('Choose the parent folder or a worktree from its current Git commit.');
    }
    const task = typeof command.task === 'string' ? command.task.trim() : '';
    if (!task || task.length > 32_000) throw new Error('Enter a task of up to 32,000 characters.');
    const title = Array.from((typeof command.title === 'string' ? command.title.trim() : '') || task.split('\n')[0]).slice(0, 80).join('');
    const executor = executorOf(modelSelection?.instanceId);
    const model = modelSelection?.model;
    const interaction = interactionModeOf(command.interactionMode);
    if (instanceOf(executor) !== modelSelection?.instanceId || typeof model !== 'string' || !model.trim() || !RUNTIME_MODES.includes(runtimeMode)) {
      throw new Error('Choose a local executor, model and access mode.');
    }
    this.requireInteraction(executor, interaction);
    if (isFullAccessExecutor(executor) && runtimeMode !== 'full-access') throw new Error(fullAccessRequired(executor));
    const childId = delegatedThreadId(commandId);
    const signature = JSON.stringify([parentThreadId, parentRunId, parentNodeId, modelSelection, runtimeMode, interaction, title, task, isolated]);
    const pending = this.delegatedRequests.get(childId);
    if (pending) {
      if (pending.signature !== signature) throw new Error('This delegation ID belongs to another request.');
      return pending.sending;
    }
    const sending = (async () => {
      const parent = await this.loaded(parentThreadId, true);
      const point = parent?.delegationPoint(parentRunId);
      if (!parent?.bindingKnown || !parent.cwd || parent.builtin || parent.sideChat || parent.archivedAt !== null
        || this.deletingThreads.has(parent.id) || !point || point.nodeId !== parentNodeId) {
        throw new Error('Choose a started turn in an available parent chat.');
      }
      const parentCwd = parent.cwd;
      await this.requireAccess();
      await this.ensureSessionResumed(parent.id, true);
      const worktree = await this.prepareDelegatedWorkspace(parent, childId, isolated);
      const cwd = worktree?.path ?? parentCwd;
      const result = await this.engine.request('session/delegate-task', {
        sessionId: parent.id, targetSessionId: childId, parentMessageSeq: point.seq, commandId, executor, model, title, cwd: parentCwd,
      });
      if (result?.sessionId !== childId) throw new Error('The engine did not confirm the delegated chat.');
      const summary = await this.readSessionSummary(childId);
      if (summary?.delegation?.parentSessionId !== parent.id || this.deletingThreads.has(childId)) {
        throw new Error('The engine could not verify the delegated chat’s parent.');
      }
      let child = this.threads.get(childId);
      if (!child) {
        child = new ThreadModel({ id: childId, title, automaticTitle: false, createdAt: this.now(), model, executor, mode: 'confirm', projectId: parent.projectId, bindingKnown: false });
        this.applyThreadMetadata(child);
        this.threads.set(childId, child);
      }
      child.setDelegation(summary.delegation);
      this.applyListedTitle(child, summary);
      child.cwd ??= parentCwd;
      child.projectId = parent.projectId;
      child.worktree = worktree;
      this.homes.set(childId, parent.projectId);
      this.changed(childId);
      const target = await this.loaded(childId, true);
      if (!target || target.archivedAt !== null || target.builtin || target.executor !== executor) {
        throw new Error('The delegated chat’s model provider or working folder changed.');
      }
      if (isolated && worktree && target.cwd === parentCwd && target.userMessageCount() === 0) {
        await this.confirmWorktree(worktree);
        await this.bindThreadWorktree(target.id, worktree);
        target.cwd = worktree.path;
      }
      if (target.cwd !== cwd) {
        throw new Error('The delegated chat’s model provider or working folder changed.');
      }
      const messageId = delegatedMessageId(commandId);
      const original = target.journalUserText(messageId);
      if (original !== undefined) {
        if (original !== task) throw new Error('This delegation ID belongs to another task.');
        return;
      }
      await this.withSelectionMutation(async () => {
        await this.applyMode(target, runtimeMode);
        const bound = (await this.engine.request('hoh/executor/access/get', { executor, sessionId: target.id }))?.session;
        if (bound?.executor !== executor || bound.model !== model || bound.runtimeMode !== target.mode) {
          throw new Error('The engine did not retain the chosen delegated model and access.');
        }
        target.setInteractionMode(interaction);
        this.setLevel(target, modelSelection.options);
      });
      this.interactions.set(target.id, interaction);
      await this.send(target, stopGeneration, messageId, task, [], interaction, undefined, undefined, { model, options: target.options });
    })();
    this.delegatedRequests.set(childId, { signature, sending });
    try { await sending; } finally { this.delegatedRequests.delete(childId); }
  }

  private async mergeThreadBack(command: Record<string, any>) {
    const sourceId = command.sourceThreadId;
    const targetId = command.targetThreadId;
    const runId = command.sourcePoint?.type === 'run' ? command.sourcePoint.runId : undefined;
    if (typeof sourceId !== 'string' || typeof targetId !== 'string' || sourceId === targetId
      || typeof runId !== 'string' || typeof command.commandId !== 'string') {
      throw new Error('Choose a completed response to bring back to its parent.');
    }
    const [source, target] = await Promise.all([this.loaded(sourceId), this.loaded(targetId)]);
    if (!source || !target || source.builtin || target.builtin || source.archivedAt !== null || target.archivedAt !== null
      || this.deletingThreads.has(sourceId) || this.deletingThreads.has(targetId)
      || source.mergeBackParentId() !== targetId) {
      throw new Error('Bring the result back to its original parent chat.');
    }
    const sourceTurnEndSeq = source.completedOwnRunEndSeq(runId);
    if (sourceTurnEndSeq === undefined) throw new Error('Choose a completed response in this branch.');
    await Promise.all([this.ensureSessionResumed(sourceId, true), this.ensureSessionResumed(targetId, true)]);
    await this.engine.request('session/merge-back', {
      sessionId: targetId, sourceSessionId: sourceId, sourceTurnEndSeq, commandId: command.commandId,
    });
  }

  private async respond(thread: ThreadModel, command: Record<string, any>) {
    const requestId = String(command.requestId ?? '');
    const request = thread.pendingRequest(requestId);
    if (!request) throw dispatchError(command, 'This request is no longer waiting for an answer.');
    if (request.kind === 'secret') throw dispatchError(command, 'Use the private credential form.');
    if (request.kind === 'user_input') {
      const answers = command.answers && typeof command.answers === 'object' ? command.answers as Record<string, unknown> : {};
      if (request.messageQuestions) {
        if (request.sending) throw dispatchError(command, 'This answer is already being sent.');
        if (Object.keys(command.attachmentsByQuestionId ?? {}).length) throw dispatchError(command, 'Remove the attachments to submit this answer.');
        const replies = request.messageQuestions.map(question => {
          const value = answers[question.id];
          const values = Array.isArray(value) ? value : [value];
          if (!values.length || values.some(part => typeof part !== 'string' || !part.trim())) throw dispatchError(command, 'Answer each question before sending.');
          return question.question + '\n' + values.join(', ').trim();
        });
        const messageId = 'async-answer:' + requestId;
        const targetMessageId = thread.activeNativeSteeringTarget();
        request.sending = true;
        try {
          await this.send(thread, this.stopGeneration, messageId, replies.join('\n\n'));
        } finally {
          request.sending = false;
        }
        thread.questionClosed(requestId, answers, this.now());
        this.changed(thread.id);
        // Delivery was admitted once. If this turn has ended, the engine keeps
        // the message in its normal queue. Never resend on a lost steer receipt.
        if (targetMessageId && thread.activeNativeSteeringTarget() === targetMessageId) {
          await this.engine.request('session/queue/steer', { sessionId: thread.id, commandId: command.commandId, messageId, targetMessageId });
        }
        return;
      }
      await this.answerUserQuestion(thread.id, requestId, command, answers);
      thread.questionClosed(requestId, answers, this.now());
      this.changed(thread.id);
      return;
    }
    if (!this.engine.decideApproval) throw dispatchError(command, 'Permission requests cannot be answered here.');
    const decision = command.decision;
    const sessionGrant = decision === 'acceptForSession';
    const needsSession = sessionGrant || decision === 'cancel';
    if (decision === 'acceptAlways' || (needsSession && !request.canAllowForSession)) {
      throw dispatchError(command, 'This approval scope is unavailable for the request.');
    }
    const feedback = typeof command.feedback === 'string' ? command.feedback.trim() : '';
    if (feedback && (decision !== 'decline' || !request.supportsRejectionFeedback)) {
      throw dispatchError(command, 'Rejection feedback is unavailable for the request.');
    }
    const outcome = sessionGrant ? 'allowed-for-session' : decision === 'accept' ? 'allowed-once'
      : decision === 'cancel' ? 'cancelled' : 'rejected';
    await this.engine.decideApproval(requestId, outcome, needsSession || feedback ? thread.id : undefined, feedback || undefined);
    thread.approvalResolved({ approvalId: requestId, outcome }, this.now());
    this.changed(thread.id);
  }

  private async answerUserQuestion(threadId: string, requestId: string, command: Record<string, any>, answers: Record<string, unknown>) {
    if (!this.engine.answerQuestion) throw dispatchError(command, 'Questions cannot be answered here.');
    const question = this.questions.get(requestId);
    if (question && question.sessionId !== threadId) throw dispatchError(command, 'This question belongs to another chat.');
    const answerValues: Record<string, unknown> = Object.assign(Object.create(null), answers);
    const grouped = command.attachmentsByQuestionId;
    const used = new Set<string>();
    let receipt: string | undefined;
    if (grouped !== undefined) {
      if (!grouped || typeof grouped !== 'object' || Array.isArray(grouped)) throw dispatchError(command, 'Invalid question attachments.');
      const prepared = new Map<string, { type: 'file' | 'image'; name: string; data: string; mimeType?: string }[]>();
      for (const [questionId, attachments] of Object.entries(grouped)) {
        if (!Array.isArray(attachments)) throw dispatchError(command, 'Invalid question attachments.');
        if (!attachments.length) continue;
        if (!question || !this.questionsWithAttachments.has(question)) throw dispatchError(command, 'Remove the attachments to submit this answer.');
        if (!question.questions.some(item => item.id === questionId && !item.intent)) throw dispatchError(command, 'These attachments do not belong to this question.');
        if (!Object.hasOwn(answerValues, questionId)) answerValues[questionId] = '';
        const uploads = [];
        for (const { kept } of this.keptAttachments(attachments, questionDraftKey(question, questionId))) {
          if (used.has(kept.id)) throw dispatchError(command, 'An attachment may appear only once in an answer.');
          used.add(kept.id);
          if (used.size > MAX_ATTACHMENTS) throw dispatchError(command, `You can attach up to ${MAX_ATTACHMENTS} files per question response.`);
          uploads.push(kept.type === 'image'
            ? { type: kept.type, name: kept.name, data: kept.data, mimeType: kept.mimeType }
            : { type: kept.type, name: kept.name, data: base64Of(new Uint8Array(await kept.blob.arrayBuffer())) });
        }
        prepared.set(questionId, uploads);
      }
      if (prepared.size) {
        if (this.questions.get(requestId) !== question) throw dispatchError(command, 'This request is no longer waiting for an answer.');
        const result = await this.engine.request('session/question/attachments/prepare', {
          sessionId: threadId, requestId, attachmentsByQuestionId: Object.fromEntries(prepared),
        });
        if (typeof result?.receipt !== 'string' || result.receipt.length !== 36 || this.questions.get(requestId) !== question) {
          throw dispatchError(command, 'This request is no longer waiting for an answer.');
        }
        receipt = result.receipt;
      }
    }
    await this.engine.answerQuestion(requestId, { ...questionAnswer(question, answerValues), ...(receipt ? { attachmentReceipt: receipt } : {}) }, question?.generation);
    for (const id of used) this.uploads.delete(id);
    if (this.questions.get(requestId) === question) {
      this.questions.delete(requestId);
      this.questionGenerations.delete(requestId);
    }
  }

  private async respondToSecret(input: Record<string, any>) {
    const fail = (reason: string): never => { throw new RpcFailure({ _tag: 'SecretRequestError', reason }); };
    const thread = this.threads.get(input.threadId);
    const id = typeof input.turnItemId === 'string' && input.turnItemId.startsWith('item-question-')
      ? input.turnItemId.slice('item-question-'.length) : '';
    if (!thread || thread.pendingRequest(id)?.kind !== 'secret' || this.questions.get(id)?.sessionId !== thread.id) {
      return fail('not_found');
    }
    const answer = input.answer;
    const save = answer?.type === 'save' && typeof answer.secret === 'string';
    if (!this.engine.answerSecret || (!save && answer?.type !== 'decline')) return fail('store_failed');
    try {
      await this.engine.answerSecret(thread.id, id, save ? answer.secret : null);
    } catch { return fail('store_failed'); }
    this.questions.delete(id);
    this.questionGenerations.delete(id);
    if (thread.questionClosed(id, null, this.now(), save ? 'saved' : 'declined')) this.changed(thread.id);
    this.flush();
  }

  private async respondImmediately(threadId: string, command: Record<string, any>) {
    const thread = this.threads.get(threadId);
    const requestId = String(command.requestId ?? '');
    if (thread?.pendingRequest(requestId)) return this.respond(thread, command);
    const question = this.questions.get(requestId);
    if (command.answers || command.attachmentsByQuestionId) {
      if (!question) throw dispatchError(command, 'This request is no longer waiting for an answer.');
      if (question.questions.some(entry => entry.intent?.kind === 'secret-file'))
        throw dispatchError(command, 'Use the private credential form.');
      await this.answerUserQuestion(threadId, requestId, command, command.answers ?? {});
      if (thread?.questionClosed(requestId, command.answers ?? {}, this.now())) this.changed(thread.id);
    } else if (this.engine.decideApproval) {
      if (command.decision === 'acceptForSession' || command.decision === 'acceptAlways' || command.decision === 'cancel') {
        throw dispatchError(command, 'This approval scope is unavailable for the request.');
      }
      if (typeof command.feedback === 'string' && command.feedback.trim()) {
        throw dispatchError(command, 'Rejection feedback is unavailable for the request.');
      }
      await this.engine.decideApproval(requestId, command.decision === 'accept' ? 'allowed-once' : 'rejected');
    } else throw dispatchError(command, 'This request is no longer available.');
  }

  private updateThreadOrganization(thread: ThreadModel, patch: ThreadMetadata) {
    this.threadMetadata.update(thread.id, patch);
    thread.applyOrganization(patch);
    if (patch.pinnedAt !== undefined) thread.pinnedAt = patch.pinnedAt;
    if (patch.pinOrderKey !== undefined) thread.pinOrderKey = patch.pinOrderKey;
    this.changed(thread.id);
  }

  private async organizeThread(thread: ThreadModel, command: Record<string, any>) {
    const type = command.type;
    const visits = type === 'thread.visit' && command.opened === true ? await loadThreadSearch() : null;
    if (!thread.loaded && ['thread.mark-unread', 'thread.settle', 'thread.auto-settle', 'thread.snooze'].includes(type)) {
      const journal = this.journalFor(thread);
      if (!journal.ready) await this.replayJournal(thread, journal);
    }
    if (this.threads.get(thread.id) !== thread || this.deletingThreads.has(thread.id)) {
      throw new Error('This chat is being deleted or was deleted.');
    }
    if (thread.archivedAt !== null && !['thread.visit', 'thread.mark-unread', 'thread.tag.set'].includes(type)) {
      throw new Error('This chat is archived.');
    }
    const now = this.now();
    const state = thread.organization;
    let patch: ThreadMetadata;
    switch (type) {
      case 'thread.visit': {
        const visitedAt = Date.parse(command.visitedAt);
        if (!Number.isFinite(visitedAt)) throw new Error('Invalid chat visit time.');
        if (state.lastVisitedAt !== null && visitedAt <= state.lastVisitedAt && !visits) return;
        patch = {
          lastVisitedAt: Math.max(state.lastVisitedAt ?? visitedAt, visitedAt),
          ...(visits ? { opens: visits.recordThreadOpen(state.opens, now,
            typeof command.searchQuery === 'string' ? command.searchQuery : undefined) } : {}),
        };
        // The visit tracker follows shell rows. A read receipt should not republish a large transcript
        // or move its search sequence while a response is streaming.
        this.threadMetadata.update(thread.id, patch);
        thread.applyOrganization(patch);
        const sequence = ++this.sequence;
        for (const sink of this.shellSinks) sink.emit({
          kind: 'thread.updated', sequence, location: thread.archivedAt === null ? 'active' : 'archive', thread: thread.shell(),
        });
        return;
      }
      case 'thread.mark-unread': {
        const completedAt = thread.latestRunCompletion();
        if (completedAt === null) throw new Error('This chat has no completed run to mark unread.');
        patch = { lastVisitedAt: completedAt - 1 };
        if (state.snoozedUntil !== null && state.snoozedUntil <= now) {
          Object.assign(patch, { snoozedUntil: null, snoozedAt: null, lastSnoozeWakeAt: state.snoozedUntil });
        }
        break;
      }
      case 'thread.auto-settle': case 'thread.settle': {
        if (type === 'thread.auto-settle' && (state.settledOverride !== null || state.autoSettleDisabledAt !== null
          || !(Date.parse(command.snapshotAt) >= thread.updatedAt))) {
          throw new Error('The chat changed before automatic settlement.');
        }
        if (thread.activeRunId() || thread.engineRunning || thread.hasPendingApproval()) {
          throw new Error('Wait for this chat to finish before settling it.');
        }
        if (command.expectedLatestRunId !== undefined && command.expectedLatestRunId !== thread.shell().latestRunId) {
          throw new Error('The chat received another run before settlement.');
        }
        const requested = typeof command.settledAt === 'string' ? Date.parse(command.settledAt) : NaN;
        patch = {
          settledOverride: 'settled', settledAt: state.settledAt ?? (Number.isFinite(requested) ? requested : now),
          unsettledAt: null, pinnedAt: null, pinOrderKey: null, activeOrderKey: null, snoozedUntil: null, snoozedAt: null,
        };
        break;
      }
      case 'thread.unsettle': {
        const restored = command.restoreUnsettledAt;
        const at = restored === null ? null : typeof restored === 'string' ? Date.parse(restored) : now;
        if (at !== null && !Number.isFinite(at)) throw new Error('Invalid chat unsettle time.');
        if (state.settledOverride === 'active') return;
        patch = { settledOverride: 'active', settledAt: null, unsettledAt: at };
        break;
      }
      case 'thread.snooze': {
        const until = Date.parse(command.snoozedUntil);
        if (!(until > now)) throw new Error('Choose a snooze time in the future.');
        if (thread.hasPendingApproval()) throw new Error('A chat waiting for an approval cannot be snoozed.');
        patch = { snoozedUntil: until, snoozedAt: now };
        break;
      }
      case 'thread.unsnooze':
        if (state.snoozedUntil === null) return;
        patch = { snoozedUntil: null, snoozedAt: null, lastSnoozeWakeAt: now };
        break;
      case 'thread.auto-settle.set':
        patch = { autoSettleDisabledAt: command.enabled ? null : state.autoSettleDisabledAt ?? now };
        break;
      case 'thread.active.reorder': {
        const key = typeof command.orderKey === 'string' ? command.orderKey.trim() : '';
        if (!key || thread.pinnedAt !== null || state.settledOverride === 'settled') {
          throw new Error('Only active chats can be reordered here.');
        }
        patch = { activeOrderKey: key };
        break;
      }
      case 'thread.tag.set': {
        const tag = threadTag(command.tag);
        if (!tag || typeof command.tagged !== 'boolean') throw new Error('Invalid chat tag.');
        if (command.tagged === state.tags.includes(tag)) return;
        patch = { tags: command.tagged ? [...state.tags, tag] : state.tags.filter(value => value !== tag) };
        break;
      }
      default: throw new Error('Invalid chat action.');
    }
    this.updateThreadOrganization(thread, patch);
  }

  private async dispatch(command: Record<string, any>) {
    const stopGeneration = this.stopGeneration;
    const type = String(command.type ?? '');
    const directId = typeof command.threadId === 'string' ? command.threadId : '';
    if ([directId, command.sourceThreadId, command.targetThreadId, command.parentThreadId].some(id => typeof id === 'string' && isNativeSubagentThreadId(id))) {
      throw dispatchError(command, 'This provider subagent chat is read-only.');
    }
    if ((type === 'thread.stop' || type === 'run.interrupt') && directId) {
      try {
        const existing = this.threads.get(directId);
        // Never issue an unbound native cancel for an unloaded chat: the host cannot prove
        // which turn the visible Stop belonged to.
        if (existing) await this.cancel(existing, typeof command.runId === 'string' ? command.runId : undefined, command.holdQueue === true);
        this.flush(); return { sequence: this.sequence };
      } catch (error) {
        throw error instanceof RpcFailure ? error : dispatchError(command, errorText(error));
      }
    }
    if (type === 'runtime-request.respond' && directId) {
      try {
        await this.respondImmediately(directId, command);
        this.flush(); return { sequence: this.sequence };
      } catch (error) {
        throw error instanceof RpcFailure ? error : dispatchError(command, errorText(error));
      }
    }
    await this.start();
    // List actions use shell metadata. A native child Stop uses the current process's live task handle.
    const changesWorktree = type === 'thread.metadata.update' && typeof command.worktreePath === 'string';
    const useInMemoryThread = !changesWorktree && (type === 'subagent.stop' || THREAD_ORGANIZATION_COMMANDS.has(type)
      || ['thread.metadata.update', 'thread.pin', 'thread.unpin', 'thread.pin.reorder', 'thread.archive', 'thread.unarchive', 'thread.delete',
        'thread.pull-request.link', 'thread.pull-request.unlink'].includes(type));
    try {
      const thread = typeof command.threadId === 'string'
        ? useInMemoryThread ? this.threads.get(command.threadId) : await this.loaded(command.threadId)
        : undefined;
      const needThread = () => { if (!thread) throw dispatchError(command, 'This chat does not exist.'); return thread; };
      switch (type) {
        case 'thread.fork': await this.forkThread(command); break;
        case 'thread.merge_back': await this.mergeThreadBack(command); break;
        case 'delegated_task.request': await this.delegateTask(command, stopGeneration); break;
        case 'thread.create': {
          if (thread && typeof command.projectId === 'string' && command.projectId !== thread.projectId) throw new Error('A conversation cannot change its project folder. Start a new chat.');
          const workspace: WorktreeStrategy | undefined = typeof command.worktreePath === 'string' ? {
            type: 'existing_worktree', worktreePath: command.worktreePath,
            ...(typeof command.branch === 'string' ? { branch: command.branch } : {}),
          } : undefined;
          if (thread && workspace && thread.worktree?.path !== workspace.worktreePath) throw new Error('This chat already has a working folder.');
          if (!thread) await this.createThread(command.threadId, command.title, command.modelSelection?.model, command.runtimeMode, command.projectId, command.modelSelection?.instanceId, command.interactionMode, undefined, workspace);
          break;
        }
        case 'message.dispatch': {
          const target = needThread();
          if (command.freshContext === true && target.pendingMergeBackSource() !== undefined) {
            throw new Error('Send a message without /clear to apply the brought-back context first.');
          }
          const interaction = command.interactionMode === undefined ? undefined : interactionModeOf(command.interactionMode);
          const freshContext = command.freshContext === true;
          if (freshContext) this.requireFreshContext(target);
          this.requireInteraction(target.executor, interaction);
          if (command.modelSelection?.instanceId && executorOf(command.modelSelection.instanceId) !== target.executor) throw dispatchError(command, 'A conversation cannot change its executor. Start a new chat.');
          const selection = await this.withSelectionMutation(async () => {
            if (!target.builtin && command.modelSelection?.model) {
              await this.applyModelLocked(target.executor, command.modelSelection.model);
              this.setThreadModel(target, command.modelSelection.model, command.modelSelection.options);
            } else {
              this.setLevel(target, command.modelSelection?.options);
            }
            await this.applyMode(target, command.runtimeMode);
            this.stageSideChatTitleSeed(target, command.titleSeed);
            return { model: target.model, options: target.options ? structuredClone(target.options) : undefined };
          });
          // The global selection is atomic with the session's saved choices above. Never hold it
          // while waiting for this session's potentially slow prompt RPC: another chat can send.
          await this.send(target, stopGeneration, String(command.messageId), String(command.text ?? ''), command.attachments, interaction, command.context, undefined, selection, freshContext);
          break;
        }
        case 'queued-run.cancel': {
          const target = needThread();
          const runId = typeof command.runId === 'string' ? command.runId : '';
          const messageId = target.queuedNativeMessageId(runId);
          if (!messageId) throw new Error('This message has already started or is no longer queued.');
          await this.ensureSessionResumed(target.id, true);
          const result = await this.engine.request('hoh/queued-message/cancel', { sessionId: target.id, messageId });
          if (result?.cancelled !== true) throw new Error('This message has already started and cannot be cancelled by itself.');
          if (this.sendAttempts.get(messageId)?.threadId === target.id) this.forgetSendAttempt(messageId);
          if (this.threads.get(target.id) === target && target.removeCancelledQueuedRun(runId)) this.changed(target.id);
          break;
        }
        case 'queued-run.edit': await this.editQueuedMessage(needThread(), command); break;
        case 'queued-message.promote-to-steer': {
          const target = needThread();
          const unavailable = 'This queued message can no longer steer the selected turn.';
          const runId = String(command.queuedRunId ?? '');
          const targetRunId = String(command.targetRunId ?? '');
          if (target.confirmedQueuedSteer(String(command.commandId ?? ''), runId, targetRunId)) break;
          if (!this.home.canSteerQueuedMessage(target.id, runId, targetRunId)) throw new Error(unavailable);
          if (target.worktree) await this.requireThreadWorktree(target);
          const intent = target.queuedSteeringTarget(runId, targetRunId);
          if (!intent) throw new Error(unavailable);
          const result = await this.engine.request('session/queue/steer', { sessionId: target.id, commandId: command.commandId, ...intent });
          if (result?.steered !== true) throw new Error(unavailable);
          break;
        }
        case 'queue.resume': case 'queued-run.start': {
          const target = needThread();
          if (target.builtin || target.archivedAt !== null || this.deletingThreads.has(target.id)) {
            throw new Error('This chat cannot resume queued messages.');
          }
          const selected = type === 'queued-run.start';
          const runId = typeof command.runId === 'string' ? command.runId : '';
          const messageId = selected ? target.queuedNativeMessageId(runId) : undefined;
          const unavailable = 'This queued message can only be sent now while the chat is stopped.';
          if (selected && (!messageId || !this.home.canStartQueuedMessage(target.id, runId))) throw new Error(unavailable);
          if (target.worktree) await this.requireThreadWorktree(target);
          await this.ensureSessionResumed(target.id, true);
          const result = await this.engine.request('session/queue/resume', { sessionId: target.id, ...(messageId ? { messageId } : {}) });
          if (selected && result?.resumed !== true) throw new Error(unavailable);
          break;
        }
        case 'thread.stop': case 'run.interrupt': await this.cancel(needThread(), typeof command.runId === 'string' ? command.runId : undefined, command.holdQueue === true); break;
        case 'subagent.stop': {
          const target = needThread();
          const task = target.liveClaudeSubagentTask(command.subagentId, command.runId);
          if (!task) {
            throw dispatchError(command, 'This Claude subagent is no longer available to stop.');
          }
          let result: any;
          try {
            result = await this.engine.request('hoh/subagent/stop', {
              sessionId: target.id, taskId: task.taskId, toolUseId: task.toolUseId,
            });
          } catch (error) {
            const message = errorText(error);
            if (/method not found|unknown method|unsupported|not supported|not implemented|deprecated/i.test(message)) {
              throw dispatchError(command, 'This Claude CLI does not support stopping an individual subagent.');
            }
            throw error;
          }
          if (result?.stopped !== true) throw dispatchError(command, 'Claude could not confirm that this subagent stopped.');
          break;
        }
        case 'runtime-request.respond': await this.respond(needThread(), command); break;
        case 'thread.user-input.dismiss': {
          const target = needThread(); const requestId = String(command.requestId ?? '');
          const pending = target.pendingRequest(requestId);
          if (pending?.messageQuestions) {
            if (pending.sending) throw dispatchError(command, 'This answer is already being sent.');
            const at = this.now();
            const previous = this.threadMetadata.get(target.id).dismissedQuestions;
            if (this.storage) this.threadMetadata.update(target.id, { dismissedQuestions: { ...previous, [requestId]: at } });
            target.questionClosed(requestId, null, at);
            this.changed(target.id);
          } else if (pending && this.engine.answerQuestion) {
            await this.engine.answerQuestion(requestId, { cancelled: true });
            this.questions.delete(requestId);
            this.questionGenerations.delete(requestId);
            target.questionClosed(requestId, null, this.now());
            this.changed(target.id);
          }
          break;
        }
        case 'thread.runtime-mode.set': { const target = needThread(); await this.withSelectionMutation(() => this.applyMode(target, command.runtimeMode)); break; }
        case 'thread.interaction-mode.set': {
          const target = needThread();
          const interaction = interactionModeOf(command.interactionMode);
          this.requireInteraction(target.executor, interaction);
          target.setInteractionMode(interaction);
          this.interactions.set(target.id, interaction); this.save(); this.changed(target.id);
          break;
        }
        case 'thread.model-selection.set': {
          const target = needThread();
          if (command.modelSelection?.instanceId && executorOf(command.modelSelection.instanceId) !== target.executor) throw dispatchError(command, 'A conversation cannot change its executor. Start a new chat.');
          await this.withSelectionMutation(async () => {
            await this.applyModelLocked(target.executor, command.modelSelection?.model);
            // The reasoning level of T3's model menu: kept for the chat, shown by the chip, sent with each message.
            if (command.modelSelection) this.setThreadModel(target, command.modelSelection.model || target.model, command.modelSelection.options, true);
            this.changed(target.id);
          });
          break;
        }
        case 'thread.pull-request.link':
        case 'thread.pull-request.unlink':
          await this.changePullRequestLink(needThread(), command);
          break;
        case 'thread.metadata.update': {
          const target = needThread();
          if (typeof command.worktreePath === 'string') {
            await this.selectLaunchWorktree(target, target.projectId, {
              type: 'existing_worktree',
              worktreePath: command.worktreePath,
              ...(typeof command.branch === 'string' ? { branch: command.branch } : {}),
            });
          }
          if (typeof command.title === 'string' && command.title.trim()) {
            await this.setManualTitle(target, command.title.trim());
          } else if (command.regenerateTitle === true) {
            void this.armTitleRegeneration(target, String(command.commandId ?? '')).catch(() => { /* The shell reports the outcome. */ });
          } else if (command.regenerateTitle === false && target.titleRegeneration) {
            const cancellation = this.discardTitleRequest(target.id);
            target.titleRegeneration = null;
            this.changed(target.id);
            await cancellation;
          }
          break;
        }
        case 'thread.pin': case 'thread.unpin': case 'thread.pin.reorder': {
          const target = needThread();
          if (target.archivedAt !== null) throw new Error('This chat is archived.');
          const orderKey = typeof command.orderKey === 'string' ? command.orderKey.trim() : '';
          if (type === 'thread.pin.reorder' && (target.pinnedAt === null || !orderKey)) {
            throw new Error('Only pinned chats can be reordered here.');
          }
          const now = this.now();
          const patch: ThreadMetadata = {
            pinnedAt: type === 'thread.unpin' ? null : target.pinnedAt ?? now,
            pinOrderKey: type === 'thread.unpin' ? null : orderKey || target.pinOrderKey,
          };
          if (type === 'thread.pin' && target.organization.settledOverride === 'settled') {
            Object.assign(patch, { settledOverride: 'active', settledAt: null, unsettledAt: now });
          }
          if (type === 'thread.pin' && target.organization.snoozedUntil !== null) {
            Object.assign(patch, { snoozedUntil: null, snoozedAt: null, lastSnoozeWakeAt: now });
          }
          this.updateThreadOrganization(target, patch);
          break;
        }
        case 'thread.delete': {
          const target = needThread();
          if (command.onlyIfUnused === true) {
            const loaded = target.loaded ? target : await this.loaded(target.id);
            if (!loaded || loaded.userMessageCount() > 0 || loaded.running || loaded.activeRunId()) break;
          }
          if (this.deletingThreads.has(target.id) || this.deletedThreads.has(target.id)) throw dispatchError(command, 'This chat is being deleted.');
          const previousTrashEntry = this.trashedChats.get(target.id);
          this.trashedChats.set(target.id, {
            entryId: '', id: target.id, title: target.titleText(), createdAt: target.createdAt,
            projectId: target.projectId, archivedAt: target.archivedAt,
          });
          if (!this.save()) {
            if (previousTrashEntry) this.trashedChats.set(target.id, previousTrashEntry); else this.trashedChats.delete(target.id);
            throw new Error('This chat was not moved because its title and project could not be saved. Retry saving window data first.');
          }
          this.deletingThreads.add(target.id);
          try { await this.engine.request('session/delete', { sessionId: target.id }); }
          catch (error) {
            this.deletingThreads.delete(target.id); this.resumedSessions.delete(target.id);
            if (previousTrashEntry) this.trashedChats.set(target.id, previousTrashEntry); else this.trashedChats.delete(target.id);
            this.save(); throw error;
          }
          this.deletedThreads.add(target.id);
          this.deletingThreads.delete(target.id);
          const durabilityCheck = this.durabilityChecks.get(target.id);
          if (durabilityCheck?.timer) clearTimeout(durabilityCheck.timer);
          this.durabilityChecks.delete(target.id);
          this.threads.delete(target.id);
          this.terminals?.forgetThread(target.id);
          this.secretaryContexts.delete(target.id);
          this.discardTitleRequest(target.id);
          this.wakeLocalImageReaders();
          this.dirty.delete(target.id);
          this.streamChanges.delete(target.id);
          if (this.kimiModelPreferences.delete(target.id)) this.levels.delete(target.id);
          // Preserve window-owned project, title and preferences for manual recovery from trash.
          this.homePrompts.delete(target.id); this.failedHomePrompts.delete(target.id);
          this.resumedSessions.delete(target.id); this.restored.delete(target.id);
          this.save();
          this.sequence++;
          for (const sink of this.shellSinks) sink.emit({ kind: 'thread.removed', sequence: this.sequence, location: target.archivedAt === null ? 'active' : 'archive', threadId: target.id });
          this.homeChanged();
          await this.refreshTrashEntries();
          break;
        }
        case 'thread.archive': case 'thread.unarchive': {
          const target = needThread();
          const archivedAt = type === 'thread.archive' ? this.now() : null;
          this.threadMetadata.update(target.id, { archivedAt });
          target.archivedAt = archivedAt;
          if (archivedAt !== null) {
            target.clearDelegatedWakes();
            await this.discardTitleRequest(target.id, true)?.catch(() => {});
            target.titleRegeneration = null;
          }
          if (archivedAt === null && !target.homeProjectStats) this.schedulePeekToday();
          this.changed(target.id);
          break;
        }
        default:
          if (!THREAD_ORGANIZATION_COMMANDS.has(type)) throw dispatchError(command, 'Not available in HoH.');
          await this.organizeThread(needThread(), command);
      }
    } catch (error) {
      if (error instanceof RpcFailure) throw error;
      throw dispatchError(command, errorText(error));
    }
    this.flush();
    return { sequence: this.sequence };
  }

  private async launch(input: Record<string, any>, lan?: AbortSignal) {
    const stopGeneration = this.stopGeneration;
    // Validate the restrictive interaction choice before startup/loading can read or mutate the
    // engine. In particular, an invalid mode must not widen global access on an existing thread.
    const interactionMode = input.interactionMode === undefined ? undefined : interactionModeOf(input.interactionMode);
    const threadId = typeof input.threadId === 'string' && input.threadId ? input.threadId : 'thread-' + (globalThis.crypto?.randomUUID?.() ?? this.now().toString(36));
    let sendingInitialMessage = false;
    try {
      if (isNativeSubagentThreadId(threadId)) throw new Error('This provider subagent chat is read-only.');
      await this.start();
      const existing = await this.loaded(threadId);
      if (lan && existing) throw new Error('This chat already exists. Open it to continue.');
      if (!existing) this.requireReadyProviderForNewChat();
      const requestedExecutor = executorOf(input.modelSelection?.instanceId ?? instanceOf(this.defaultExecutor()));
      this.requireInteraction(requestedExecutor, interactionMode);
      if (existing && requestedExecutor !== existing.executor) throw new Error('A conversation cannot change its executor. Start a new chat.');
      const workspaceType = input.workspaceStrategy?.type;
      if (workspaceType !== undefined && !['root', 'existing_worktree', 'worktree'].includes(workspaceType)) throw new Error('Choose a supported working folder for this chat.');
      const workspaceStrategy = workspaceType === 'existing_worktree' || workspaceType === 'worktree'
        ? input.workspaceStrategy as WorktreeStrategy : undefined;
      const launchProject = existing ? this.validateLaunchProject(existing, input.projectId) : null;
      const message = input.initialMessage;
      const automaticTitle = input.generateTitle === true ? supportsHarnessTitle(requestedExecutor) : undefined;
      let title = input.title;
      if (automaticTitle && typeof message?.text === 'string') {
        if (this.autoTitlesEnabled) title = openingChatTitle(title) || openingChatTitle(message.text) || undefined;
        else if (typeof title !== 'string' || !title.trim()) title = titleSource(message.text).split('\n', 1)[0].slice(0, 80);
      }
      const thread = existing ?? await this.createThread(threadId, title, input.modelSelection?.model, input.runtimeMode, input.projectId, input.modelSelection?.instanceId, interactionMode, automaticTitle, workspaceStrategy, lan);
      if (existing && workspaceStrategy) await this.selectLaunchWorktree(existing, input.projectId, workspaceStrategy);
      else if (existing) await this.selectLaunchProject(existing, launchProject);
      if (existing && interactionMode !== undefined) { thread.setInteractionMode(interactionMode); this.interactions.set(thread.id, interactionMode); this.save(); }
      if (message && typeof message.text === 'string') {
        const messageId = typeof message.messageId === 'string' && message.messageId ? message.messageId : 'msg-' + String(input.commandId);
        const selection = await this.withSelectionMutation(async () => {
          if (existing?.executor === 'kimi' && input.modelSelection?.model) {
            this.setThreadModel(existing, input.modelSelection.model, input.modelSelection.options);
          } else {
            this.setLevel(thread, input.modelSelection?.options);
          }
          if (existing) await this.applyMode(existing, input.runtimeMode);
          if (input.generateTitle === true) this.stageSideChatTitleSeed(thread, input.title);
          return { model: thread.model, options: thread.options ? structuredClone(thread.options) : undefined };
        });
        sendingInitialMessage = true;
        await this.send(thread, stopGeneration, messageId, message.text, message.attachments, interactionMode, message.context, undefined, selection, false, lan);
      } else if (existing) {
        await this.withSelectionMutation(() => this.applyMode(existing, input.runtimeMode));
      } else if (thread.composerTitleSeed) {
        void this.persistOpeningChatTitle(thread);
      }
      this.flush();
      return { threadId, projection: thread.projection(), resumed: !!existing, sequence: this.sequence };
    } catch (error) {
      const { code } = hostFailure(error);
      const deliveryUnconfirmed = sendingInitialMessage && (code === 'request-timeout' || code === 'connection-interrupted');
      throw new RpcFailure({
        _tag: 'OrchestrationV2ThreadLaunchError',
        commandId: String(input.commandId ?? 'unknown'),
        projectId: String(input.projectId ?? HOH_PROJECT_ID),
        message: errorText(error),
        ...(deliveryUnconfirmed ? { deliveryUnconfirmed } : {}),
      });
    }
  }

  // ---- the methods T3 calls ----

  /** LAN shares chat operations and state from this window. Native administration stays here. */
  lanHandlers(): Handlers {
    const { unary, stream } = this.handlers();
    const readConfig = async () => { await this.start(); return this.config(true); };
    const permission = (message: string) => new RpcFailure({
      _tag: 'EnvironmentAuthorizationError', requiredScope: 'orchestration:operate', message,
    });
    const dispatch: Handlers['unary'][string] = async (command, signal) => {
      await this.start();
      signal?.throwIfAborted();
      const thread = this.threads.get(command.threadId);
      if (!thread || this.deletingThreads.has(thread.id)) throw dispatchError(command, 'This chat is unavailable.');
      const { commandId, threadId, type } = command;
      if (type === 'thread.stop' || type === 'run.interrupt') {
        return this.dispatch({ commandId, threadId, type, runId: command.runId, holdQueue: command.holdQueue });
      }
      if (type === 'runtime-request.respond') {
        const request = thread.pendingRequest(command.requestId);
        const question = this.questions.get(command.requestId);
        // The UI also renders approval intents as user_input. Only plain questions
        // and asynchronous chat questions may be answered by a paired device.
        if (request?.kind !== 'user_input' || command.attachmentsByQuestionId
          || (!request.messageQuestions && (!question || question.sessionId !== thread.id
            || question.questions.some(item => item.intent != null)))) {
          throw dispatchError(command, 'Answer permission or credential requests on the host.');
        }
        return this.dispatch({ commandId, threadId, type, requestId: command.requestId, answers: command.answers });
      }
      if (type !== 'message.dispatch') throw dispatchError(command, 'Change chat or project settings on the host.');
      if (!lanText(command) || !lanId(command.messageId) || command.freshContext
        || !['start_immediately', 'queue_after_active'].includes(command.dispatchMode?.type)
        || thread.builtin || isSecretaryThreadId(thread.id) || thread.archivedAt !== null) {
        throw dispatchError(command, 'Send text to an active agent chat from this window.');
      }
      const generation = this.stopGeneration;
      const target = await this.loaded(thread.id);
      if (!target || target !== thread) throw dispatchError(command, 'This chat is unavailable.');
      try {
        // The paired device can use the chat's current host mode and model. This path does not
        // run the local dispatcher's model or access-mode changes.
        await this.send(target, generation, command.messageId, command.text, [], undefined, undefined, undefined, undefined, false, signal);
        this.flush();
        return { sequence: this.sequence };
      } catch (error) {
        throw dispatchError(command, errorText(error));
      }
    };
    return {
      unary: {
        'server.probe': unary['server.probe'],
        'server.reportClientActivity': unary['server.reportClientActivity'],
        'server.getConfig': readConfig,
        'server.getSettings': async () => (await readConfig()).settings,
        'server.refreshProviders': async () => ({ providers: (await readConfig()).providers }),
        'projects.ensureScratch': unary['projects.ensureScratch'],
        'orchestration.getArchivedShellSnapshot': unary['orchestration.getArchivedShellSnapshot'],
        'orchestration.getThreadProjection': unary['orchestration.getThreadProjection'],
        'orchestration.getTurnItem': unary['orchestration.getTurnItem'],
        'orchestration.getThreadFamily': unary['orchestration.getThreadFamily'],
        'orchestration.searchThread': unary['orchestration.searchThread'],
        'orchestration.searchThreads': unary['orchestration.searchThreads'],
        'orchestration.forceStopThread': unary['orchestration.forceStopThread'],
        'orchestration.dispatchCommand': dispatch,
        'orchestration.launchThread': async (input, signal) => {
          await this.start();
          signal?.throwIfAborted();
          const project = this.folders.get(input.projectId);
          const executor = HOH_EXECUTORS.find(candidate => instanceOf(candidate) === input.modelSelection?.instanceId);
          const model = input.modelSelection?.model;
          if (!lanId(input.threadId) || !input.initialMessage || !lanId(input.initialMessage.messageId)
            || !lanText(input.initialMessage) || input.workspaceStrategy?.type !== 'root'
            || (input.projectId !== HOH_PROJECT_ID && (!project || project.archivedAt !== null))
            || !executor || !this.readyProvider(executor) || !this.provider(executor).models.some(option => option.slug === model)
          ) throw permission('Choose an active project and a configured agent, then send a text message.');
          if (isFullAccessExecutor(executor)) {
            throw permission('Start chats that require Full access on the host.');
          }
          return this.launch({
            threadId: input.threadId, commandId: input.commandId, projectId: input.projectId,
            title: input.title.slice(0, 256), generateTitle: input.generateTitle,
            modelSelection: { instanceId: instanceOf(executor), model },
            runtimeMode: 'approval-required', interactionMode: input.interactionMode,
            workspaceStrategy: { type: 'root' },
            initialMessage: { messageId: input.initialMessage.messageId, text: input.initialMessage.text },
          }, signal);
        },
        'atelier.lan.timeline': ({ threadId, cursor, throughEntryId, view }) =>
          this.readTimeline(threadId, cursor, throughEntryId, view),
      },
      stream: {
        subscribeServerConfig: (payload, sink) => stream.subscribeServerConfig(payload, {
          ...sink,
          emit: () => sink.emit({ version: 1, type: 'snapshot', config: this.config(true) }),
        }),
        subscribeServerLifecycle: (payload, sink) => stream.subscribeServerLifecycle(payload, {
          ...sink,
          emit: (...items) => sink.emit(...items.map(item => {
            const event = item as ReturnType<HohHost['lifecycleWelcome']>;
            return event.type === 'welcome'
              ? { ...event, payload: { ...event.payload, environment: lanDescriptor(event.payload.environment) } }
              : item;
          })),
        }),
        'orchestration.subscribeShell': stream['orchestration.subscribeShell'],
        'orchestration.subscribeThread': (payload, sink) =>
          stream['orchestration.subscribeThread']({ ...payload, acceptBoundedSnapshot: true }, sink),
        'orchestration.searchThreadStream': stream['orchestration.searchThreadStream'],
        'orchestration.subscribeCommandOutput': stream['orchestration.subscribeCommandOutput'],
      },
    };
  }

  supportsProjectActions() {
    return !!this.engine.projectActionRun && !!this.engine.projectActionStatus
      && (this.platform?.os === 'linux' || this.platform?.os === 'darwin');
  }

  readonly projectActions = {
    run: async (threadId: string, projectId: string, scriptId: string) => {
      await this.start();
      return this.withSelectionMutation(async () => {
        if (!this.supportsProjectActions() || !this.engine.projectActionRun) throw new Error('Project actions are unavailable in this window.');
        const project = this.folders.get(projectId);
        if (!project || project.archivedAt !== null) throw new Error('Open the action from an active project.');
        const thread = this.threads.get(threadId);
        if (thread && (!thread.loaded || thread.projectId !== projectId || thread.archivedAt !== null || this.deletingThreads.has(threadId))) {
          throw new Error('Open an active chat in this project before running an action.');
        }
        const worktree = thread?.worktree;
        if (worktree) {
          if (worktree.projectId !== projectId || worktree.projectRoot !== project.workspaceRoot || thread?.cwd !== worktree.path) {
            throw new Error('The saved worktree is no longer attached to this chat and project.');
          }
          await this.confirmWorktree(worktree);
        } else if (thread?.cwd && thread.cwd !== project.workspaceRoot) {
          throw new Error('The chat is attached to a different project folder.');
        }
        const script = this.localSettings?.projectActions(projectId).find(action => action.id === scriptId);
        if (!script) throw new Error('This project action is no longer configured.');
        return this.engine.projectActionRun({
          threadId, name: script.name, command: script.command, projectRoot: project.workspaceRoot,
          cwd: worktree?.path ?? project.workspaceRoot,
          ...(worktree ? { identity: { repositoryId: worktree.repositoryId, checkoutId: worktree.checkoutId } } : {}),
        });
      });
    },
    status: (threadId: string, stop?: number) => this.engine.projectActionStatus?.(threadId, stop) ?? Promise.resolve(null),
  };

  private attachedProjectCheckout(cwd: string) {
    const linked = [...this.threads.values()].filter(thread => thread.worktree?.path === cwd);
    if (!linked.length) return undefined;
    const confirmed = linked.find(thread => thread.cwd === cwd && thread.archivedAt === null
      && thread.worktree && !thread.worktree.removed && !this.deletingThreads.has(thread.id))?.worktree;
    if (!confirmed || this.folders.get(confirmed.projectId)?.workspaceRoot !== confirmed.projectRoot
      || linked.some(thread => thread.worktree?.checkoutId !== confirmed.checkoutId
        || thread.worktree.repositoryId !== confirmed.repositoryId)) {
      return null;
    }
    return { repositoryId: confirmed.repositoryId, checkoutId: confirmed.checkoutId };
  }

  private projectFileWriteIdentity(cwd: string) {
    const checkout = this.attachedProjectCheckout(cwd);
    if (checkout === null) throw new Error('This worktree is no longer attached to an active project chat.');
    if (checkout) return checkout;
    const project = this.folderAt(cwd);
    if (project?.archivedAt === null || (this.workspaceKnown && this.workspaceRoot === cwd)) return undefined;
    throw new Error('Open the working folder as a project before editing a file.');
  }

  private projectFileRoots(): readonly string[] {
    const roots = new Set([...this.folders.values()].map(project => project.workspaceRoot));
    if (this.workspaceKnown) roots.add(this.workspaceRoot);
    for (const thread of this.threads.values()) if (thread.cwd) roots.add(folderPath(thread.cwd));
    return [...roots];
  }

  private streamCommandOutput(input: { threadId: string; itemId: string }, sink: StreamSink) {
    const { threadId, itemId } = input;
    let open = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let previous: { kind: 'replace'; text: string; truncated: boolean; running: boolean } | undefined;
    const emit = (text: string, truncated: boolean, running: boolean) => {
      if (!open || (previous?.text === text && previous.truncated === truncated && previous.running === running)) return;
      previous = { kind: 'replace', text, truncated, running };
      sink.emit(previous);
      if (!running) { open = false; sink.end(); }
    };
    const fail = (error: unknown) => {
      if (!open) return;
      open = false;
      sink.fail(new RpcFailure({ _tag: 'OrchestrationV2CommandOutputError', threadId, message: errorText(error) }));
    };
    const unavailable = () => new Error('This command is unavailable in this chat.');
    const start = async () => {
      if (isNativeSubagentThreadId(threadId)) {
        const child = await this.readNativeSubagent(threadId);
        const item = child?.turnItemDetail(itemId);
        if (item?.type !== 'command_execution') throw unavailable();
        emit(typeof item.output === 'string' ? item.output : '', (item.outputTruncatedChars ?? 0) > 0, false);
        return;
      }
      const thread = await this.loaded(threadId, false, true);
      if (!thread) throw unavailable();
      const read = () => {
        const command = this.threads.get(threadId) === thread && !this.deletingThreads.has(threadId) && thread.commandOutput(itemId);
        if (!command) throw unavailable();
        return command;
      };
      const poll = async () => {
        if (!open) return;
        const { address, running } = read();
        const result = address && running && !this.engineReconnecting
          ? await this.engine.request('hoh/executor/command-output', { sessionId: threadId, ...address }).catch(() => undefined)
          : undefined;
        if (!open) return;
        const command = read();
        if (!command.running) {
          emit(command.text, command.truncated, false);
          return;
        }
        const output = result?.output;
        if (typeof output?.text === 'string') emit(output.text, output.truncated === true, true);
        else if (!previous) emit(command.text, command.truncated, true);
        timer = setTimeout(() => { void poll().catch(fail); }, 250);
      };
      await poll();
    };
    void start().catch(fail);
    return () => { open = false; if (timer !== undefined) clearTimeout(timer); };
  }

  handlers(): Handlers {
    const terminals = this.terminals?.handlers();
    return {
      unary: {
        ...terminals?.unary,
        ...projectFileHandlers(this.engine, () => this.start(), () => this.projectFileRoots(), this.platform,
          input => this.openKeybindingsInEditor(input), cwd => this.projectFileWriteIdentity(cwd)),
        'server.probe': () => ({}),
        // Focus and typing reports of the window: nothing to schedule here, accepted and dropped.
        'server.reportClientActivity': () => undefined,
        'server.getConfig': async () => { await this.start(); return this.config(); },
        'server.refreshUsageRates': () => usagePricing,
        'server.getUsageSummary': async (input: UsageSummaryInput) => {
          await this.start();
          await this.peekInFlight;
          return usageSummary(
            input,
            [...this.threads.values()].filter(thread => this.sessionVisible(thread.id)),
            this.peeked,
            this.localSettings?.windowPreferences(),
          );
        },
        'server.getSettings': async () => { await this.start(); return this.settings(); },
        'server.upsertKeybinding': payload => this.editKeybinding(payload, 'upsertKeybinding'),
        'server.removeKeybinding': payload => this.editKeybinding(payload, 'removeKeybinding'),
        'server.updateSettings': async (payload: any) => {
          await this.start();
          const patch = payload?.patch && typeof payload.patch === 'object' ? { ...payload.patch } : {};
          let windowPreferencesChanged = false;
          try {
            if (!this.localSettings && (patch.usagePriceOverrides !== undefined || patch.usageModelAliases !== undefined
              || patch.defaultProjectScripts !== undefined || patch.projectScriptOverrides !== undefined || patch.projectSettingsOverrides !== undefined)) {
              throw new Error('Local preferences storage is unavailable.');
            }
            windowPreferencesChanged = this.localSettings?.updateWindowPreferences(patch, payload?.providerInstanceMutation) ?? false;
          } catch {
            throw new RpcFailure({
              _tag: 'ServerSettingsError',
              settingsPath: 'HoH window preferences',
              operation: 'write-file',
            });
          }
          // The default mode is where new threads start; the model is the engine's choice for new chats.
          if (typeof patch.defaultRuntimeMode === 'string') { this.defaultMode = accessModeOf(patch.defaultRuntimeMode); this.save(); }
          if (patch.defaultModelSelection?.model) {
            await this.applyModel(executorOf(patch.defaultModelSelection.instanceId), patch.defaultModelSelection.model);
            this.providerSelectionExplicit = true;
            this.save();
          }
          delete patch.defaultRuntimeMode; delete patch.defaultModelSelection;
          // Only whole values are kept: a nested patch is partial and would not decode as a setting.
          const primitive = (value: unknown) => value === null || ['string', 'number', 'boolean'].includes(typeof value);
          for (const [key, value] of Object.entries(patch)) {
            if (primitive(value) || (Array.isArray(value) && value.every(primitive))) this.settingsOverrides = { ...this.settingsOverrides, [key]: value };
          }
          if (windowPreferencesChanged) this.configChanged();
          else for (const sink of this.configSinks) sink.emit({ version: 1, type: 'settingsUpdated', payload: { settings: this.settings() } });
          if (typeof patch.promptSuggestionsEnabled === 'boolean') {
            for (const id of this.promptSuggestionWatches.keys()) this.refreshPromptSuggestion(id);
          }
          return this.settings();
        },
        // T3's "Start without a project": the chats' folder is that project.
        'projects.ensureScratch': async () => {
          await this.start();
          this.showProject();
          return { projectId: HOH_PROJECT_ID };
        },
        'projects.mutate': (mutation: any) => this.mutateProject(mutation ?? {}),
        'projects.createNew': (payload: any) => this.createNamedProject(payload ?? {}),
        'projects.searchEntries': (payload: any) => this.searchEntries(payload ?? {}),
        'assets.persistChatAttachments': (payload: any) => this.persistAttachments(payload ?? {}),
        'secrets.answerRequest': (payload: any) => this.respondToSecret(payload ?? {}),
        'attachments.createUploadUrl': (payload: any) => this.createUploadUrl(payload ?? {}),
        // The composer verifies staged uploads here. The timeline resolves saved attachments here too.
        'assets.createUrl': async (payload: any) => {
          const resource = payload?.resource;
          if (resource?._tag === 'project-favicon' || resource?._tag === 'draft-workspace-file') {
            return this.projectIconAsset(resource);
          }
          if (resource?._tag === 'attachment') {
            const id = String(resource.attachmentId ?? '');
            if (!attachmentIdPattern.test(id)) throw new RpcFailure({ _tag: 'AssetAttachmentNotFoundError', resource });
            if (/^html-[a-f0-9]{32}$/.test(id)) {
              const thread = Array.from(this.threads.values()).find(candidate => candidate.hasVisual(id));
              const relativeUrl = thread && resource.mimeType === 'text/html' && resource.disposition === 'inline'
                ? await this.engine.previewVisual?.({ sessionId: thread.id, attachmentId: id }).catch(() => undefined)
                : undefined;
              if (!relativeUrl || !/^hoh-preview:\/\/localhost\/[a-f0-9]{48}$/.test(relativeUrl)) {
                throw new RpcFailure({ _tag: 'AssetAttachmentNotFoundError', resource });
              }
              return { relativeUrl, expiresAt: this.now() + 15 * 60_000 };
            }
            const upload = this.uploads.get(id);
            const relativeUrl = this.previewUrls.get(id)
              ?? (upload?.type === 'image' ? this.previewUrl(upload) : await this.filePreview(id, upload).catch(() => undefined));
            if (!relativeUrl) throw new RpcFailure({ _tag: 'AssetAttachmentNotFoundError', resource });
            return { relativeUrl, expiresAt: this.now() + UPLOAD_TTL_MS };
          }
          if (resource?._tag !== 'media-file') throw new RpcFailure({ _tag: 'EnvironmentAuthorizationError', message: 'Not available in HoH.', requiredScope: 'orchestration:read' });
          const threadId = typeof resource.threadId === 'string' ? resource.threadId : '';
          const path = typeof resource.path === 'string' ? resource.path : '';
          // A relative Markdown image is joined by T3 before the optimistic draft owns its
          // authoritative cwd. Remember that root before awaiting createThread, then rebase
          // only hostOnly (originally relative) paths after the folder becomes known.
          const requestedWorkspaceRoot = this.workspaceRoot;
          // Snapshot the live RPC order before start()/loaded() can yield to the later
          // subscribe/launch calls. A restored conversation has a durable home and is
          // never treated as an unregistered draft merely because startup is still slow.
          const admittedBeforeRegistration = !this.threads.has(threadId)
            && !this.homes.has(threadId)
            && !this.threadSinks.has(threadId)
            && !this.creatingThreads.has(threadId);
          if (!threadId || !path) throw new RpcFailure({ _tag: 'AssetWorkspaceContextNotFoundError', resource });
          if (path.length > 4096) throw new RpcFailure({
            _tag: 'AssetWorkspaceAssetNotFoundError', resource,
            detail: 'Image unavailable: the image path is too long.',
          });
          let context: LocalImageThreadContext | undefined;
          try { context = await this.localImageThreadContextForPath(threadId, path, admittedBeforeRegistration); }
          catch (error) {
            if (error instanceof LocalImageContextCapacityError) throw new RpcFailure({
              _tag: 'AssetWorkspaceAssetNotFoundError', resource, detail: error.message,
            });
            context = undefined;
          }
          if (!context) throw new RpcFailure({ _tag: 'AssetWorkspaceContextNotFoundError', resource });
          const { thread } = context;
          try {
            const imagePath = context.admittedBeforeRegistration && resource.hostOnly === true
              ? localImagePathAtRoot(path, requestedWorkspaceRoot, thread.cwd ?? '')
              : path;
            const image = await this.localImageUrl(
              thread.id,
              imagePath,
              thread.cwd,
              typeof resource.manualRefreshToken === 'string' ? resource.manualRefreshToken : undefined,
            );
            return {
              relativeUrl: image.url,
              expiresAt: this.now() + UPLOAD_TTL_MS,
              ...(image.sourcePath.length <= 1024 ? { sourcePath: image.sourcePath } : {}),
              fileRevision: image.revision,
            };
          } catch (error) {
            throw new RpcFailure({
              _tag: 'AssetWorkspaceAssetNotFoundError', resource,
              detail: englishError(error, 'Image unavailable: the file could not be read safely.').slice(0, 512),
            });
          }
        },
        'attachments.delete': (payload: any) => {
          const id = String(payload?.attachmentId ?? '');
          this.slots.delete(id); this.uploads.delete(id);
          if (!this.sentPreviewIds.has(id) && !this.fileReferences.has(id)) this.dropFilePreview(id);
          // Removing an unsent draft frees its URL. A sent message owns its preview independently:
          // this same RPC is T3's normal post-send upload cleanup.
          if (!this.sentPreviewIds.has(id)) {
            const url = this.previewUrls.get(id);
            if (url) URL.revokeObjectURL(url);
            this.previewUrls.delete(id);
          }
          return null;
        },
        'filesystem.browse': (payload: any) => this.browse(payload ?? {}),
        // The scan is native and bounded; it returns local project paths/counts without blocking
        // the shell or reading conversation bodies.
        'agentSessions.scan': async () => {
          try {
            return {
              ...(await this.engine.scanAgentSessionProjects?.() ?? { candidates: [] }),
              scannedAt: this.iso(),
            };
          } catch (error) {
            throw new RpcFailure({
              _tag: 'AgentSessionScanError',
              operation: 'read-projects',
              cause: { name: 'Error', message: errorText(error) },
            });
          }
        },
        'server.refreshProviders': async (payload: any) => {
          await this.start();
          const requested = payload?.instanceId;
          const targets = requested === undefined ? HOH_EXECUTORS : HOH_EXECUTORS.filter(executor => instanceOf(executor) === requested);
          const cwd = typeof payload?.cwd === 'string' ? payload.cwd.trim() : '';
          const snapshot = (executor: HohExecutor) => presentProvider(this.provider(executor), this.localSettings?.windowPreferences());
          if (cwd) {
            const providers = await Promise.all(targets.map(async executor => {
              if (this.discoveries[executor] === null) await this.discoveryInFlight[executor]?.promise;
              return { ...snapshot(executor), workspaceSnapshots: [await this.workspaceSnapshot(cwd, executor)] };
            }));
            return { providers };
          }
          // Welcome requests a snapshot during startup. Join the current probes without cancelling their retries.
          const observeStartup = requested === undefined && !payload?.refreshModels && !payload?.reloadSecrets
            && targets.some(executor => this.checkedAt[executor] === undefined);
          if (observeStartup) {
            await Promise.all(targets.map(executor => this.discoveryInFlight[executor]?.promise));
          } else {
            const results = await Promise.all(targets.map(executor => this.readProvider(executor, 'refresh')));
            const failed = targets.find((_, index) => results[index] === null);
            if (failed) throw new Error(this.discoveryFailures[failed] ?? 'The provider check was interrupted. Retry the check.');
          }
          return { providers: targets.map(snapshot) };
        },
        'provider.uploadFeedback': input => this.uploadCodexFeedback(input),
        'orchestration.dispatchCommand': (command: any) => this.dispatch(command ?? {}),
        'orchestration.launchThread': (input: any) => this.launch(input ?? {}),
        'orchestration.searchThread': (input: FindInput & { threadId: string }) => this.findInChat(input),
        'orchestration.searchThreads': (input: any, signal?: AbortSignal) => this.searchChats(input ?? {}, signal),
        'orchestration.getThreadFamily': async ({ threadId }) => {
          await this.start();
          const target = this.threads.get(threadId);
          const root = target?.sideChat?.parentSessionId ?? target?.id;
          return {
            snapshotSequence: this.sequence,
            threads: root ? [...this.threads.values()]
              .filter(thread => thread.archivedAt === null && (thread.id === root || thread.sideChat?.parentSessionId === root))
              .map(thread => thread.shell()) : [],
          };
        },
        'orchestration.getArchivedShellSnapshot': async () => {
          await this.start();
          const available = !this.engineReconnecting && (
            (this.sessionsKnown && !this.sessionListFailure) || await new Promise<boolean>(resolve => {
              const timeout = setTimeout(() => resolve(false), 5_000);
              const finish = (ready: boolean) => { clearTimeout(timeout); resolve(ready); };
              void this.readSessions(this.sessionInventoryGeneration, () => finish(true)).then(finish, () => finish(false));
            })
          );
          if (!available || this.engineReconnecting) {
            throw new RpcFailure({
              _tag: 'OrchestrationV2GetShellSnapshotError',
              message: this.sessionListFailure ?? (this.engineReconnecting
                ? 'Atelier is reconnecting. Retry when the engine is ready.'
                : 'Atelier could not read the archived chats. Try again.'),
            });
          }
          const { snapshot } = this.shellSnapshot();
          return { schemaVersion: snapshot.schemaVersion, snapshotSequence: snapshot.snapshotSequence, projects: snapshot.projects, threads: snapshot.archivedThreads };
        },
        'orchestration.getThreadProjection': async (payload: any) => {
          await this.start();
          const id = String(payload?.threadId ?? '');
          const thread = isNativeSubagentThreadId(id) ? await this.readNativeSubagent(id) : await this.loaded(id);
          if (!thread) throw new RpcFailure({ _tag: 'OrchestrationV2GetThreadProjectionError', threadId: String(payload?.threadId ?? 'unknown'), message: 'This chat does not exist.' });
          return thread.projection();
        },
        'orchestration.getTurnItem': async (payload: { threadId: string; itemId: string; revision?: string }) => {
          const threadId = String(payload?.threadId ?? '');
          try {
            await this.start();
            const outputPage = /^full-output:(\d+)$/.exec(String(payload?.revision ?? ''));
            const offset = outputPage ? Number(outputPage[1]) : undefined;
            if (isNativeSubagentThreadId(threadId)) {
              const child = await this.readNativeSubagent(threadId);
              return { item: child?.turnItemDetail(String(payload?.itemId ?? ''), offset) ?? null };
            }
            const thread = await this.loaded(threadId, false, true);
            const item = thread && this.threads.get(threadId) === thread && !this.deletingThreads.has(threadId)
              ? thread.turnItemDetail(String(payload?.itemId ?? ''), offset) : null;
            return { item };
          } catch (error) {
            throw new RpcFailure({ _tag: 'OrchestrationV2GetThreadProjectionError', threadId, message: errorText(error) });
          }
        },
        'orchestration.forceStopThread': async (payload: any) => {
          const id = String(payload?.threadId ?? '');
          let outcome: unknown;
          try {
            // Stopping a live process must not wait on history, capability reads or provider discovery.
            const thread = this.threads.get(id);
            if (!thread || this.engineReconnecting || this.deletingThreads.has(id)) throw new Error('This chat is unavailable.');
            const runId = typeof payload?.runId === 'string' ? payload.runId : undefined;
            const messageId = thread.forceStopMessageId(runId);
            outcome = messageId === undefined ? 'superseded'
              : (await this.engine.request('session/force-stop', { sessionId: id, messageId }))?.outcome;
          } catch (error) {
            throw new RpcFailure({ _tag: 'OrchestrationV2ForceStopThreadError', threadId: id, cause: { name: 'Error', message: errorText(error) } });
          }
          if (outcome === 'released' || outcome === 'releasing') return { outcome, sharedWithThreadIds: [] };
          throw new RpcFailure({ _tag: 'OrchestrationV2ForceStopThreadError', threadId: id,
            ...(outcome === 'superseded' ? { reason: 'superseded' } : {}),
          });
        },
        'vcs.refreshStatus': payload => this.git.refresh(payload),
        'vcs.refreshBranch': async payload => { await this.git.refresh(payload); },
        'vcs.listRefs': payload => this.git.listRefs(payload),
        'vcs.removeWorktree': payload => this.removeThreadWorktree(payload),
        'vcs.switchRef': payload => this.git.switchRef(payload),
        'vcs.pull': payload => this.git.pull(payload),
        'review.getDiffPreview': payload => this.git.diffPreview(payload),
        'review.getBranchCommits': payload => this.git.branchCommits(payload),
        'review.getDiffFileContents': payload => this.git.fileContents(payload),
        'orchestration.getThreadTitles': async (payload: any) => {
          await this.start();
          const titles: Record<string, string> = {};
          for (const id of Array.isArray(payload?.threadIds) ? payload.threadIds : []) {
            const thread = this.threads.get(id);
            if (thread) titles[id] = thread.shell().title;
          }
          return titles;
        },
      },
      stream: {
        ...terminals?.stream,
        'orchestration.subscribeCommandOutput': (input, sink) => this.streamCommandOutput(input, sink),
        'orchestration.searchThreadStream': (input: FindInput & { threadId: string }, sink) => {
          const controller = new AbortController();
          void this.findInChat(input, result => sink.emit(result), controller.signal).then(result => {
            if (controller.signal.aborted) return;
            sink.emit(result);
            sink.end();
          }, error => { if (!controller.signal.aborted) sink.fail(error); });
          return () => controller.abort();
        },
        subscribeServerConfig: (_payload, sink) => {
          this.configSinks.add(sink);
          void this.start().then(
            () => { if (this.configSinks.has(sink)) sink.emit({ version: 1, type: 'snapshot', config: this.config() }); },
            error => { if (this.configSinks.delete(sink)) sink.fail(error); },
          );
          return () => { this.configSinks.delete(sink); };
        },
        // T3 shows nothing until the server welcomes it (apps/web/src/components/onboarding/FirstRunGate.tsx).
        // No bootstrap project or thread: T3 decides on its welcome page from the list alone (no project and
        // no chat is a fresh workspace, apps/web/src/onboarding/firstRun.logic.ts) and its own saved
        // `onboardingCompletedAt`.
        subscribeServerLifecycle: (_payload, sink) => {
          let open = true;
          void this.start().then(() => {
            if (!open) return;
            sink.emit(this.lifecycleWelcome(this.sessionsKnown ? 'complete' : 'pending'));
            this.lifecycleSinks.add(sink);
          }, error => {
            if (!open) return;
            open = false;
            sink.fail(error);
          });
          return () => { open = false; this.lifecycleSinks.delete(sink); };
        },
        subscribeVcsStatus: (payload, sink) => this.git.subscribe(payload, sink),
        subscribeVcsBranch: (payload, sink) => this.git.subscribe(payload, sink, true),
        'git.runStackedAction': (payload, sink) => this.git.runAction(payload, sink),
        'orchestration.subscribeShell': (payload: any, sink) => {
          let open = true;
          void this.start().then(() => {
            if (!open) return;
            sink.emit(this.shellSnapshot());
            this.shellSinks.add(sink);
            if (payload?.requestCompletionMarker) {
              if (this.sessionsKnown) sink.emit({ kind: 'synchronized' });
              else this.shellCompletionSinks.add(sink);
            }
          }, error => {
            if (!open) return;
            open = false;
            sink.fail(error);
          });
          return () => { open = false; this.shellSinks.delete(sink); this.shellCompletionSinks.delete(sink); };
        },
        'orchestration.subscribePromptSuggestion': (payload: any, sink) => {
          const threadId = typeof payload?.threadId === 'string' ? payload.threadId : '';
          let watch = this.promptSuggestionWatches.get(threadId);
          if (!watch) this.promptSuggestionWatches.set(threadId, watch = { sinks: new Set(), value: null });
          const own = watch;
          // Revalidate a cached result before offering it to a new composer.
          this.refreshPromptSuggestion(threadId);
          own.sinks.add(sink);
          sink.emit(own.value);
          return () => {
            own.sinks.delete(sink);
            if (!own.sinks.size && this.promptSuggestionWatches.get(threadId) === own) this.promptSuggestionWatches.delete(threadId);
          };
        },
        'orchestration.subscribeThread': (payload: any, sink) => {
          const threadId = String(payload?.threadId ?? '');
          const nativeChild = isNativeSubagentThreadId(threadId);
          let open = true;
          let sinks = this.threadSinks.get(threadId);
          if (!sinks) this.threadSinks.set(threadId, sinks = new Set());
          if (!nativeChild) this.registerLocalImageContext(threadId);
          const own = sinks;
          own.add(sink);
          if (payload?.acceptBoundedSnapshot) this.boundedSinks.add(sink);
          void this.start().then(async () => {
            if (!open) return undefined;
            if (nativeChild) {
              const child = await this.readNativeSubagent(threadId);
              if (!child) throw new Error('This subagent chat does not exist.');
              return child;
            }
            const provisional = this.threads.get(threadId);
            if (provisional && !provisional.loaded && !provisional.bindingKnown) {
              this.sinkSequences.set(sink, 0);
              sink.emit(this.threadSnapshot(provisional));
            }
            if (provisional && !provisional.loaded && payload?.acceptBoundedSnapshot === true) {
              this.provisionalTail(provisional, sink, () => open);
            }
            return this.loaded(threadId, false, true);
          }).then(thread => {
            if (!open) return;
            // A thread that does not exist yet (a draft) gets its first snapshot when it is created.
            if (thread) {
              const sequence = this.projectionSequence(thread);
              const canResume = sequence !== 0 && payload?.requestCompletionMarker && payload.afterSequence === sequence;
              if (!canResume && this.sinkSequences.get(sink) !== sequence) {
                sink.emit(this.threadSnapshot(thread, sequence, this.boundedSinks.has(sink)));
              }
              if (payload?.requestCompletionMarker) sink.emit({ kind: 'synchronized' });
              this.sinkSequences.set(sink, sequence);
            } else {
              this.sinkSequences.set(sink, 0);
              const created = this.threads.get(threadId);
              if (created?.loaded) this.publishThread(created);
            }
          }, error => {
            if (!open) return;
            own.delete(sink);
            if (!own.size && this.threadSinks.get(threadId) === own) this.threadSinks.delete(threadId);
            sink.fail(new RpcFailure({ _tag: 'OrchestrationV2GetThreadProjectionError', threadId, message: errorText(error) }));
          });
          return () => {
            open = false;
            own.delete(sink);
            if (own.size || this.threadSinks.get(threadId) !== own) return;
            this.threadSinks.delete(threadId);
            const thread = this.threads.get(threadId);
            if (!thread?.cwd) this.settleLocalImageContext(threadId, undefined);
            if (thread) return;
            this.failedLocalImageContexts.delete(threadId);
          };
        },
      },
    };
  }

  /** For tests and diagnostics. */
  thread(id: string) { return this.threads.get(id); }
  get projectId() { return HOH_PROJECT_ID; }
}
