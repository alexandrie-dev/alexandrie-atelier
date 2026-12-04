// One HoH chat as a T3 thread. The engine's session events (the same ones the current window reads:
// ui/src/screens/chat/projection.mjs) are folded into T3's `OrchestrationV2ThreadProjection` and
// `OrchestrationV2ThreadShell` (packages/contracts/src/orchestrationV2.ts), in their encoded JSON form.
// One user message is one run; answers, tool steps, permission requests and questions are turn items.
import { EXECUTOR_INSTANCES, runtimeModeOf, type HohAccessMode, type HohExecutor, type T3InteractionMode } from './config.ts';
import { journalFiles, type ShownFile } from './composer.ts';
import type { EngineQuestion } from './engine.ts';
import { providerFailure } from './errors.ts';
import { isAttachmentBootstrapTitle, selectTitleMessages, shortGeneratedTitle, titleSource, type ChatTitleMessage } from './chat-title.ts';
import { isSecretaryThreadId, readSecretaryPromptPrefix } from './secretary-chat.ts';
import { readThreadOrganization, type ThreadOrganization } from './thread-metadata.ts';
import type { SearchableMessage, SearchableTurnItem } from './thread-search.ts';
import type { SessionListResult } from '../../../protocol/core.ts';
type SessionSideChat = NonNullable<SessionListResult['sessions'][number]['sideChat']>;
type ChatTitleKind = NonNullable<SessionListResult['sessions'][number]['chatTitle']>['kind'];

export const HOH_PROJECT_ID = 'hoh-project';
export const NO_PROJECT_TITLE = 'No project';
const NODE_ID = 'hoh-node';
const CLAUDE_SUBAGENT_PREFIX = 'subagent-claude-';
const INLINE_TOOL_OUTPUT_LIMIT = 8_192;
const TOOL_DETAIL_OUTPUT_LIMIT = 131_072;
export const TOOL_OUTPUT_PAGE_SIZE = 16_384;
const TOOL_OUTPUT_MARKER = '\n\n…\n\n';

function boundedToolOutput(value: string, limit: number) {
  if (value.length <= limit) return { output: value, outputTruncatedChars: 0 };
  const available = limit - TOOL_OUTPUT_MARKER.length;
  const headSize = Math.ceil(available / 2);
  const tailSize = Math.floor(available / 2);
  const output = value.slice(0, headSize) + TOOL_OUTPUT_MARKER + value.slice(-tailSize);
  return { output, outputTruncatedChars: value.length - available };
}

function fileSearchResults(output: string) {
  const results: Array<{ fileName: string; line?: number; column?: number; preview?: string }> = [];
  for (const rawLine of output.split(/\r?\n/)) {
    if (results.length >= 200) break;
    const line = rawLine.trim();
    if (!line || /^(?:no (?:files? )?(?:found|matches)|no matches found|0 matches?)\.?$/i.test(line)) continue;
    const match = /^(.*?):(\d{1,9})(?::(\d{1,9}))?:\s?(.*)$/.exec(line);
    if (match?.[1]?.trim()) {
      results.push({ fileName: match[1].trim(), line: Number(match[2]), ...(match[3] ? { column: Number(match[3]) } : {}), ...(match[4] ? { preview: match[4] } : {}) });
    } else if (/^(?:\.?\.?\/|\/|[\w.-]+\/)[^\s]+$/.test(line) || /^[\w.-]+\.[A-Za-z0-9_-]+$/.test(line)) {
      results.push({ fileName: line });
    }
  }
  return results;
}

const iso = (ms: number) => new Date(ms).toISOString();
const nullableIso = (ms: number | null) => ms === null ? null : iso(ms);
const record = (value: unknown): Record<string, any> => value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, any> : {};
const text = (value: unknown) => typeof value === 'string' ? value : '';
const nonBlank = (value: string, fallback: string) => value.trim() ? value.trim() : fallback;
function localizedApprovalText(value: { readonly en: string; readonly [locale: string]: string | undefined } | undefined): string | undefined {
  if (!value) return undefined;
  const appLocale = typeof document === 'undefined' ? '' : document.documentElement.lang;
  const browserLocales = typeof navigator === 'undefined' ? [] : [...(navigator.languages ?? []), navigator.language];
  const languages = [appLocale, ...browserLocales];
  for (const language of languages) {
    if (!language) continue;
    const key = language.toLowerCase();
    const match = Object.keys(value).find(locale => locale.toLowerCase() === key)
      ?? Object.keys(value).find(locale => locale.toLowerCase().split('-')[0] === key.split('-')[0]);
    if (match && value[match]?.trim()) return value[match]!.trim();
  }
  return text(value.en).trim() || Object.values(value).find((candidate): candidate is string => !!candidate?.trim())?.trim();
}
export function contentText(blocks: unknown): string {
  return Array.isArray(blocks) ? blocks.filter(block => block?.type === 'text').map(block => text(block.text)).join('') : '';
}
function contentReasoning(blocks: unknown): string {
  return Array.isArray(blocks) ? blocks.filter(block => block?.type === 'reasoning').map(block => text(block.text)).filter(Boolean).join('\n\n') : '';
}
function argumentsOf(value: unknown): Record<string, any> {
  try { return record(typeof value === 'string' ? JSON.parse(value) : value); } catch { return {}; }
}

type Status = 'idle' | 'pending' | 'running' | 'waiting' | 'completed' | 'failed' | 'cancelled' | 'interrupted';
const itemIsOpen = (status: Status) => status === 'running' || status === 'waiting' || status === 'pending';
const NATIVE_SUBAGENT_STATUSES = ['pending', 'running', 'waiting', 'completed', 'failed', 'interrupted'] as const;
interface NativeSubagent {
  id: string;
  runId: string | null;
  status: Status;
  title: string | null;
  model: string | null;
  prompt: string;
  result: string | null;
  startedAt: string;
  completedAt: string | null;
  updatedAt: string;
}

function codexHomeAgentName(agent: NativeSubagent): string {
  const title = agent.title;
  if (title && !title.startsWith('/root/')) return title;

  const assignment = agent.prompt.split('\n', 1)[0].trim();
  if (assignment) return assignment;

  const leaf = title?.split('/').filter(Boolean).at(-1)?.replace(/[-_]+/g, ' ').trim();
  return leaf ? leaf.charAt(0).toUpperCase() + leaf.slice(1) : 'Codex agent';
}

type RunStatus = 'queued' | 'running' | 'waiting' | 'completed' | 'interrupted' | 'failed' | 'cancelled';
interface TokenUsage { usedTokens: number; maxTokens?: number; inputTokens: number; cachedInputTokens: number; outputTokens: number; reasoningOutputTokens: number; updatedAt: string }
const GOAL_STATUSES = ['active', 'paused', 'blocked', 'usage_limited', 'budget_limited', 'complete'] as const;
type GoalStatus = typeof GOAL_STATUSES[number];
interface Goal {
  objective: string;
  status: GoalStatus;
  pauseReason?: string;
  tokensUsed?: number;
  tokenBudget?: number | null;
  timeUsedSeconds?: number;
}

function readGoal(value: unknown): Goal | null {
  const data = record(value);
  const objective = text(data.objective).trim();
  const status = GOAL_STATUSES.find(status => status === data.status);
  if (!objective || !status) return null;
  const usage = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
  const pauseReason = text(data.pauseReason).trim();
  return { objective, status, ...(pauseReason ? { pauseReason } : {}), tokensUsed: usage(data.tokensUsed), tokenBudget: usage(data.tokenBudget), timeUsedSeconds: usage(data.timeUsedSeconds) };
}
interface Run { id: string; ordinal: number; model?: string; userMessageId: string; status: RunStatus; requestedAt: number; startedAt: number | null; completedAt: number | null; engineStartedAt?: number; useEngineStartOnStop?: boolean; lastJournalAt?: number; tokenUsage?: TokenUsage; cacheCreationTokens?: number; interruptedOnShutdown?: boolean }
export type Item = Record<string, any> & { id: string; type: string; status: Status; runId: string | null; ordinal: number };
/** Items are appended in ordinal order. Removed transient rows can leave gaps. */
function firstAtOrdinal(items: readonly Item[], ordinal: number) {
  let low = 0;
  let high = items.length;
  while (low < high) {
    const mid = low + Math.floor((high - low) / 2);
    if (items[mid].ordinal < ordinal) low = mid + 1;
    else high = mid;
  }
  return low;
}

/** Attachment metadata used by the T3 timeline. */
export type ShownAttachment = ShownFile | { readonly type: 'image'; readonly id: string; readonly name: string; readonly mimeType: string; readonly sizeBytes: number };

function attachmentProjection(attachments: readonly ShownAttachment[]) {
  const records = attachments.flatMap(attachment =>
    attachment.type === 'file' && attachment.contextId ? [{
      version: 1, kind: 'file', contextId: attachment.contextId, label: attachment.name.slice(0, 200),
      attachmentId: attachment.id, name: attachment.name, mimeType: attachment.mimeType, sizeBytes: attachment.sizeBytes,
    }] : [],
  );
  return {
    attachments: attachments.map(attachment => {
      if (attachment.type === 'image') return attachment;
      const { contextId: _contextId, ...file } = attachment;
      return file;
    }),
    ...(records.length ? { context: { version: 1, records } } : {}),
  };
}
interface Message { id: string; runId: string | null; role: 'user' | 'assistant' | 'system'; text: string; streaming: boolean; interrupted?: boolean; createdAt: number; updatedAt: number; attachments?: ShownAttachment[] }
interface JournalTurn {
  id: unknown;
  runs: Run[];
  kimiRequestedModel?: string;
  outcome?: { seq: number; reason: string };
}
interface MessageJournal { seq: number; turn: JournalTurn | null; hasImage?: boolean }
interface Request {
  id: string; kind: string; status: 'pending' | 'resolved' | 'expired' | 'cancelled';
  createdAt: number; resolvedAt: number | null; decision?: string; answers?: Record<string, unknown>;
}
interface Live {
  attemptId: string;
  key: string;
  turn: unknown;
  parts: Partial<Record<'text' | 'reasoning', { itemId: string; raw: string }>>;
  last: number;
  gapped: boolean;
}

/** What a tool call is, by the name the engine reports (Claude's tools and the engine's own). */
function toolKind(name: string): 'command' | 'write' | 'read' | 'search' | 'web' | 'other' {
  const lower = name.toLowerCase();
  if (['bash', 'shell', 'run_command', 'exec', 'run_code', 'bashoutput'].includes(lower)) return 'command';
  if (['write', 'edit', 'multiedit', 'write_file', 'file_write', 'str_replace_editor', 'edit_file', 'notebookedit'].includes(lower)) return 'write';
  if (['read', 'read_file', 'file_read', 'read_image'].includes(lower)) return 'read';
  if (['grep', 'glob', 'ls', 'find'].includes(lower)) return 'search';
  if (['webfetch', 'websearch', 'web_fetch', 'web_search'].includes(lower)) return 'web';
  return 'other';
}

/** Claude's own names of its tools, which T3 writes in a request (the engine reports them in lower case). */
const CLAUDE_TOOL_NAMES: Readonly<Record<string, string>> = {
  bash: 'Bash', read: 'Read', write: 'Write', edit: 'Edit', multiedit: 'MultiEdit', notebookedit: 'NotebookEdit',
  grep: 'Grep', glob: 'Glob', ls: 'LS', webfetch: 'WebFetch', websearch: 'WebSearch', todowrite: 'TodoWrite', task: 'Task',
};

/**
 * A permission request as T3 makes one for Claude (apps/server ClaudeAdapterV2.ts `canUseTool`): its kind by
 * the tool (`providerRequestKindFromClaudeTool`) and its text the command itself, else "Tool: file" or
 * "Tool: input" (`summarizeClaudeToolRequest`). T3 titles the card by the kind ("Command approval").
 */
function toolRequest(name: string, args: Record<string, any>, cwd: string | null = null): { requestKind: string; prompt?: string } {
  const kind = toolKind(name);
  const requestKind = kind === 'write' ? 'file-change' : kind === 'read' || kind === 'search' ? 'file-read' : 'command';
  const str = (value: unknown) => typeof value === 'string' && value.trim() !== '' ? value.trim() : undefined;
  const first = (keys: string[]) => keys.map(key => str(args[key])).find((value): value is string => value !== undefined);
  const inFolder = (path: string) => cwd && path.startsWith(cwd.replace(/\/+$/, '') + '/') ? path.slice(cwd.replace(/\/+$/, '').length + 1) : path;
  const lower = name.toLowerCase();
  // A subagent: what it is for, its kind small, the start of its task (two lines at most). Never the call's JSON.
  if (lower === 'task' || lower === 'agent') {
    const lines = [`Subagent: ${first(['description']) ?? 'task'}`];
    const type = first(['subagent_type']);
    if (type) lines[0] += ` (${type})`;
    const task = first(['prompt'])?.split('\n').map(line => line.trim()).filter(Boolean).slice(0, 2).join('\n');
    if (task) lines.push(task.length > 160 ? task.slice(0, 157) + '...' : task);
    return { requestKind, prompt: lines.join('\n') };
  }
  const command = first(['command']);
  if (command) return { requestKind, prompt: command };
  const tool = CLAUDE_TOOL_NAMES[lower] ?? name;
  if (!tool.trim()) return { requestKind };
  const subject = first(['cmd', 'script']) ?? first(['file_path', 'path', 'filename', 'fileName', 'notebook_path']);
  if (subject) return { requestKind, prompt: kind === 'write' || kind === 'read' ? inFolder(subject).slice(0, 400) : `${tool}: ${inFolder(subject).slice(0, 400)}` };
  // An unknown tool: its name and the key fields as lines, no JSON.
  const lines = Object.entries(args).slice(0, 4).map(([key, value]) => {
    const shown = typeof value === 'string' ? value : typeof value === 'number' || typeof value === 'boolean' ? String(value) : Array.isArray(value) ? `${value.length} items` : value && typeof value === 'object' ? '{…}' : '';
    const one = shown.replace(/\s+/g, ' ').trim();
    return `${key}: ${one.length > 120 ? one.slice(0, 117) + '...' : one}`;
  });
  return { requestKind, prompt: [tool, ...lines].join('\n') };
}

const STEP_TYPES = new Set(['command_execution', 'file_change', 'file_search', 'web_search', 'dynamic_tool']);

/** Remove harness-only hand-back control text while preserving the subagent's actual report. */
export function visibleSubagentResult(value: unknown): string {
  let result = text(value).trim().replace(/<tools-used-before-summary>[\s\S]*?<\/tools-used-before-summary>\s*/gi, '').trim();
  if (result.startsWith('[Subagent hand-back]')) {
    result = result.replace(/^\[Subagent hand-back\][\s\S]*?\bThe report follows:\s*/i, '').trim();
  }
  return result;
}

/** One chat on the home screen. `state`: working, waiting (for the person's answer), done, ended (stopped or failed). */
export interface HomeEntry {
  id: string; title: string; projectId: string;
  providerInstanceId: string;
  projectStats?: HomeProjectStats;
  /** Present only for an actionable request in a side chat, so Home can name its parent. */
  parentTitle?: string;
  pluginCreator?: boolean;
  pinnedAt?: number;
  state: 'working' | 'waiting' | 'done' | 'ended';
  /** Stable across replay: runs are rebuilt in the same order even when their message ids change after a restart. */
  turnOrdinal: number;
  startedAt: number; doneAt: number | null;
  steps: { done: number; total: number };
  /** Home-only action: a completed executor turn still needs the person's sign-off. */
  canComplete?: boolean;
  /** The window or engine went away during the turn. */
  interrupted?: boolean;
  /** The person explicitly stopped this turn; Home keeps it visible without presenting it as a crash. */
  stopped?: boolean;
  /** The executor ended this run with an error; it remains Inactive but is distinguishable from a clean close. */
  failed?: boolean;
  request?: { id: string; kind: 'approval' | 'question'; requestKind: string | null; text: string };
  requestStartedAt?: number;
  /** Subagents of the run: Claude's Task (Agent) calls — name and kind from the call, state from its result. */
  agents: HomeAgent[];
}

export interface HomeProjectStats {
  prompts: number;
  peakContextTokens?: number;
  reportedCostUsd?: number;
}
export interface HomeAgent {
  id: string; name: string; kind: string; state: 'working' | 'waiting' | 'done' | 'failed' | 'interrupted';
  startedAt: number; doneAt: number | null; currentStep: string | null; result: string | null;
}

/** Claude starts a subagent with its Task tool (named Agent in newer versions): the call is the subagent. */
const isSubagentCall = (item: Item) => item.type === 'dynamic_tool' && ['task', 'agent'].includes(String(item.toolName ?? '').toLowerCase());

export interface ThreadSeed {
  readonly id: string;
  readonly title?: string;
  readonly automaticTitle?: boolean;
  readonly createdAt: number;
  readonly updatedAt?: number;
  readonly model: string;
  readonly mode: HohAccessMode;
  readonly executor?: HohExecutor;
  readonly bindingKnown?: boolean;
  readonly interactionMode?: T3InteractionMode;
  /** The T3 project the chat belongs to: "No project" unless it was started in a folder project. */
  readonly projectId?: string;
}

export class ThreadModel {
  readonly id: string;
  title: string;
  automaticTitlePending: boolean;
  latestTitleCompletionSeq = -1;
  lastLiveTitleCompletionAt?: number;
  latestCodexTitleRouteSeq = -1;
  savedChatTitleKind?: ChatTitleKind;
  savedChatTitleSeq = -1;
  pendingTitleBeforeJournal?: string;
  composerTitleSeed?: string;
  createdAt: number;
  updatedAt: number;
  private selectedModel: string;
  private modelConfirmed: boolean;
  private runsWithoutModel = false;
  get hasConfirmedModel() { return this.modelConfirmed; }
  get model() { return this.selectedModel; }
  /** A provider default can label the picker before the session reports the model its turns used. */
  setDisplayModel(value: string) {
    this.selectedModel = value;
    this.modelConfirmed = false;
  }
  set model(value: string) {
    this.selectedModel = value;
    this.modelConfirmed = (this.bindingKnown || this.builtin) && value !== 'unknown';
    // History can be replayed before the first binding arrives. Fill only missing
    // run models once, preserving models recorded by individual journal turns.
    if (this.modelConfirmed && this.runsWithoutModel) {
      for (const run of this.runs) run.model ??= value;
      this.runsWithoutModel = false;
    }
  }
  mode: HohAccessMode;
  executor: HohExecutor;
  bindingKnown: boolean;
  sideChat: SessionSideChat | undefined;
  /** The engine explicitly reported a built-in agent rather than an external executor. */
  builtin = false;
  clearBinding() {
    this.bindingKnown = false;
    this.builtin = false;
    this.modelConfirmed = false;
  }
  /** Durable `approval/asked` can arrive before the native `approval.pending`; keep its exact id. */
  private readonly approvalDetails = new Map<string, { requestKind: string; prompt?: string; itemId?: string }>();
  interactionMode: T3InteractionMode;
  /** The actual interaction policy of the running process, independent of the next selection. */
  runningInteractionMode: T3InteractionMode | null = null;
  projectId: string;
  /** Last complete journal projection, kept for Home while a cold chat is being read. */
  homeProjectStats?: HomeProjectStats;
  pluginAuthoringPrefixes: readonly string[] = [];
  pluginCreator?: boolean;
  /** The folder the chat works in, as its history records it (`working-directory/change`); null until known. */
  cwd: string | null = null;
  /** History was read from the engine (or the chat is new); until then only the shell row is known. */
  loaded = false;
  /** The model options the person chose for this chat (T3's reasoning level): shown in the chip and sent with every message. */
  options: { id: string; value: unknown }[] | undefined;
  running = false;
  /** The engine itself said the chat is working (`session.status`), not just its history. */
  engineRunning = false;
  private persistenceWarning: 'unsaved' | 'interrupted' | null = null;
  private persistenceTail: { fromSeq: number; throughSeq: number } | null = null;
  /** The person pressed Stop for the current turn: however it ends, it ends stopped. */
  private stopRequested = false;
  /** The last turn was closed by `settleUnfinished`, a guess the engine may still correct. */
  private settledByGuess = false;
  archivedAt: number | null = null;
  pinnedAt: number | null = null;
  pinOrderKey: string | null = null;
  organization = readThreadOrganization({});
  titleRegeneration: { requestId: string; startedAt: string } | null = null;
  lastTitleRegeneration?: { requestId: string; completedAt: string; status: 'renamed' | 'unchanged' | 'failed'; message?: string };
  private readonly seen = new Set<number>();
  private readonly runs: Run[] = [];
  private readonly runsById = new Map<string, Run>();
  private kimiJournalModel: string | undefined;
  private journalTurn: JournalTurn | null = null;
  private readonly journalTurnsById = new Map<unknown, JournalTurn>();
  private readonly messageJournal = new WeakMap<Message, MessageJournal>();
  private readonly items: Item[] = [];
  private readonly itemsById = new Map<string, Item>();
  /** Full tool text is kept out of thread snapshots and fetched only by a scoped page request. */
  private readonly fullToolOutputs = new Map<string, string>();
  private readonly itemsByRun = new Map<string, Set<Item>>();
  private readonly childrenByParent = new Map<string, Set<Item>>();
  private readonly codexSubagents = new Map<string, NativeSubagent>();
  /** Current-process Claude task identities observed in live typed telemetry. Replay never arms Stop. */
  private readonly claudeNativeTasks = new Map<string, { taskId: string; toolUseId: string; runId: string | null }>();
  private currentClaudeTaskLaunch: string | null = null;
  private readonly openItems = new Set<Item>();
  private readonly rootItems: Item[] = [];
  private readonly rootSubagents = new Set<Item>();
  private readonly changedSubagents = new Set<Item>();
  private readonly messages: Message[] = [];
  private readonly messagesById = new Map<string, Message>();
  private userMessages = 0;
  private readonly requests: Request[] = [];
  // A live request is immediately answerable, but older replayed turn/end events must not close it.
  private readonly deferredRequestIds = new Set<string>();
  private readonly plans: Record<string, any>[] = [];
  private readonly live = new Map<string, Live>();
  private readonly retired = new Set<string>();
  private readonly streamGaps = new Map<string, string>();
  private readonly streamGapNotices = new Map<string, string>();
  private readonly calls = new Map<string, string>();
  private readonly backgroundJobs = new Map<string, string>();
  private nativeSessionId: string | null = null;
  private goal: Goal | null = null;
  /** Name and input of each tool call by the engine's call id: a permission request names its call. */
  private readonly toolInputs = new Map<string, { name: string; args: Record<string, any>; itemId: string }>();
  /** A run `turn/start` reopened: the engine starts a turn before it records the turn's message. */
  private reopened: { run: Run; status: RunStatus; completedAt: number | null } | null = null;
  /** Messages T3 sent that the engine has not echoed yet: T3's id is kept for the echo. */
  private readonly outgoing: { text: string; messageId: string; at: number }[] = [];
  private readonly echoed = new Map<string, string>();
  private readonly kimiCancelledReceipts = new Set<string>();
  private readonly editableMessages = new Map<string, { engineId: string; authoringPrefix?: string }>();
  private peakContextTokens?: number;
  private reportedCostUsd?: number;
  private reportedCostChanged = false;
  private readonly reportedCosts = new Map<number, { ledger: string; source: string; total: number }>();
  private ordinal = 0;
  private promptTimes: Record<string, number> = {};
  private stopTimes: Record<string, number> = {};
  restoreStopTimes(times: Record<string, number> | undefined) { this.stopTimes = times ?? {}; }
  markStopTime(at: number, ordinal = this.stopRunOrdinal()) {
    if (ordinal === undefined) return;
    this.stopTimes[String(ordinal)] = at;
    if (this.executor !== 'kimi') this.stopRequested = true;
  }
  clearStopTime(ordinal: number) { this.stopRequested = false; delete this.stopTimes[String(ordinal)]; }
  requestStop(at: number) {
    const run = this.stopRun();
    if (!run) return undefined;
    const id = 'item-stop-request-' + run.id;
    if (!this.item(id)) this.addItem({ ...this.base(id, 'run_interrupt_request', 'running', at, run.id), message: 'Stopping…' });
    this.touch(at);
    return { runId: run.id, ordinal: run.ordinal };
  }
  markStopUnresponsive(runId: string, at: number) {
    const item = this.item('item-stop-request-' + runId);
    if (!item || item.type !== 'run_interrupt_request') return false;
    Object.assign(item, { unresponsiveAt: iso(at), updatedAt: iso(at) });
    this.touch(at);
    return true;
  }
  clearStopRequest(runId: string, at: number) {
    const item = this.item('item-stop-request-' + runId);
    if (!item || item.type !== 'run_interrupt_request') return false;
    this.removeItem(item);
    this.touch(at);
    return true;
  }
  stopRunId(ordinal: number) { return this.runs.find(run => run.ordinal === ordinal)?.id; }
  hasPendingStopRequest() {
    const run = this.stopRun();
    return !!run && this.item('item-stop-request-' + run.id)?.type === 'run_interrupt_request';
  }
  confirmedStopOrdinal() {
    const run = this.runs.at(-1);
    return run && this.item('item-stop-' + run.id)?.type === 'run_interrupt_result' ? run.ordinal : undefined;
  }
  hasGappedStreams() { return this.streamGaps.size > 0; }
  /** Durable start from the engine; turn/start normally precedes its user/message. */
  private pendingTurnStart: number | null = null;
  /** Until the next message, a start may belong to the preceding open run or a new one. */
  private pendingStartJournal: { run: Run; previous: number | undefined } | null = null;

  restorePromptTimes(times: Record<string, number> | undefined) { this.promptTimes = times ?? {}; }
  promptTime(messageId: string): number | undefined { return this.runsById.get('run-' + messageId)?.requestedAt; }

  constructor(seed: ThreadSeed) {
    this.id = seed.id;
    this.title = seed.title ?? '';
    this.automaticTitlePending = seed.automaticTitle ?? (!this.title.trim() || /^(?:new chat|new thread)$/i.test(this.title.trim()));
    this.createdAt = seed.createdAt;
    this.updatedAt = seed.updatedAt ?? seed.createdAt;
    this.selectedModel = seed.model;
    this.mode = seed.mode;
    this.executor = seed.executor ?? 'claude';
    this.bindingKnown = seed.bindingKnown ?? true;
    this.modelConfirmed = this.bindingKnown && seed.model !== 'unknown';
    this.interactionMode = this.executor !== 'claude' ? 'default' : seed.interactionMode ?? 'default';
    this.projectId = seed.projectId ?? HOH_PROJECT_ID;
  }

  private touch(at: number) { if (at > this.updatedAt) this.updatedAt = at; }
  private item(id: string) { return this.itemsById.get(id); }

  updatePersistenceWarning(
    next: 'unsaved' | 'saved' | 'interrupted',
    at: number,
    tail?: { fromSeq: number; throughSeq: number },
  ): boolean {
    // A replacement process cannot confirm a previous process's buffered events.
    if (this.persistenceWarning === 'interrupted') return false;
    if (next === 'interrupted' && this.persistenceWarning !== 'unsaved') return false;
    if (next === 'saved' && (tail?.fromSeq !== this.persistenceTail?.fromSeq
      || tail?.throughSeq !== this.persistenceTail?.throughSeq)) return false;
    const warning = next === 'saved' ? null : next;
    const nextTail = warning === 'unsaved' ? tail ?? this.persistenceTail : warning === 'interrupted' ? this.persistenceTail : null;
    if (warning === this.persistenceWarning
      && nextTail?.fromSeq === this.persistenceTail?.fromSeq
      && nextTail?.throughSeq === this.persistenceTail?.throughSeq) return false;
    const id = `durability-warning-${this.id}`;
    const previous = this.item(id);
    if (previous) this.removeItem(previous);
    this.persistenceWarning = warning;
    this.persistenceTail = nextTail;
    if (warning) {
      const range = this.persistenceTail
        ? ` Events ${this.persistenceTail.fromSeq}–${this.persistenceTail.throughSeq} (${this.persistenceTail.throughSeq - this.persistenceTail.fromSeq + 1} total).`
        : '';
      this.addItem({
        ...this.base(id, 'system_notice', 'completed', at, null),
        level: 'warning',
        message: warning === 'unsaved'
          ? `Some recent conversation updates are not saved yet.${range} Retrying automatically.`
          : `The engine stopped before Atelier could confirm that recent conversation updates were saved.${range}`,
      });
    }
    return true;
  }

  restorePersistenceWarning(tail: { fromSeq: number; throughSeq: number }, at: number) {
    this.updatePersistenceWarning('unsaved', at, tail);
    this.updatePersistenceWarning('interrupted', at);
  }

  private addItem(item: Item) {
    this.items.push(item);
    if (!this.itemsById.has(item.id)) this.itemsById.set(item.id, item);
    if (itemIsOpen(item.status)) this.openItems.add(item);
    if (item.parentItemId == null) {
      this.rootItems.push(item);
      if (isSubagentCall(item)) this.rootSubagents.add(item);
    } else {
      let children = this.childrenByParent.get(item.parentItemId);
      if (!children) this.childrenByParent.set(item.parentItemId, children = new Set());
      children.add(item);
    }
    if (item.runId !== null) this.linkItemToRun(item, item.runId);
  }

  private linkItemToRun(item: Item, runId: string) {
    if (item.runId !== null) this.itemsByRun.get(item.runId)?.delete(item);
    item.runId = runId;
    let items = this.itemsByRun.get(runId);
    if (!items) this.itemsByRun.set(runId, items = new Set());
    items.add(item);
  }

  private removeItem(item: Item) {
    const parent = this.item(item.parentItemId);
    if (parent && this.changedSubagents.delete(parent)) this.refreshSubagent(parent);
    this.changedSubagents.delete(item);
    this.items.splice(firstAtOrdinal(this.items, item.ordinal), 1);
    if (this.itemsById.get(item.id) === item) {
      const next = this.items.find(candidate => candidate.id === item.id);
      if (next) this.itemsById.set(item.id, next);
      else this.itemsById.delete(item.id);
    }
    this.openItems.delete(item);
    if (item.runId !== null) this.itemsByRun.get(item.runId)?.delete(item);
    if (item.parentItemId == null) {
      this.rootItems.splice(firstAtOrdinal(this.rootItems, item.ordinal), 1);
      this.rootSubagents.delete(item);
    } else this.childrenByParent.get(item.parentItemId)?.delete(item);
  }

  private addMessage(message: Message) {
    this.messages.push(message);
    if (!this.messagesById.has(message.id)) this.messagesById.set(message.id, message);
    if (message.role === 'user') this.userMessages++;
  }

  private currentRun() { return this.runs.at(-1); }
  latestKimiJournalModel() { return this.kimiJournalModel; }
  private isKimiJournal() {
    return this.executor === 'kimi' || this.kimiJournalModel !== undefined || this.journalTurn?.kimiRequestedModel !== undefined;
  }
  private kimiTurnRun(turnId: unknown) {
    const turn = this.journalTurn;
    return turn && (turnId == null || turn.id === turnId) ? turn.runs.at(-1) ?? null : null;
  }
  private linkLiveItems(run: Run, turn: string, unassignedOnly = false) {
    for (const live of this.live.values()) {
      if (String(live.turn ?? '') !== turn) continue;
      for (const part of Object.values(live.parts)) {
        const item = this.item(part.itemId);
        if (item && item.runId !== run.id && (!unassignedOnly || item.runId === null)) this.linkItemToRun(item, run.id);
      }
    }
  }
  private inferredEnd(run: Run, fallback: number) {
    return !run.useEngineStartOnStop && run.lastJournalAt !== undefined
      ? Math.max(run.startedAt ?? run.requestedAt, run.lastJournalAt) : fallback;
  }
  private base(id: string, type: string, status: Status, at: number, runId = this.currentRun()?.id ?? null, parentItemId: string | null = null): Item {
    return {
      id, threadId: this.id, runId, nodeId: null, providerThreadId: null, providerTurnId: null, nativeItemRef: null,
      parentItemId, ordinal: this.ordinal++, status, title: null,
      startedAt: iso(at), completedAt: itemIsOpen(status) ? null : iso(at), updatedAt: iso(at), type,
    };
  }
  private stoppedItemTime(item: Item, at: number) {
    const run = item.runId === null ? undefined : this.runsById.get(item.runId);
    if (this.isKimiJournal() && run?.status !== 'interrupted') return at;
    const stoppedAt = run && this.stopTimes[String(run.ordinal)];
    return typeof stoppedAt === 'number' && Number.isFinite(stoppedAt) ? Math.min(at, stoppedAt) : at;
  }
  private settleItem(item: Item, status: Status, at: number) {
    at = this.stoppedItemTime(item, at);
    item.status = status; item.updatedAt = iso(at);
    if (itemIsOpen(status)) this.openItems.add(item);
    else this.openItems.delete(item);
    item.completedAt = itemIsOpen(status) ? null : iso(at);
    if ('streaming' in item) item.streaming = false;
  }

  /**
   * The person sent this from T3: shown at once, with its pictures; the engine's echo of it (same id, or `sent`: the text
   * as it went to the engine) is not shown again.
   */
  sendLocal(messageId: string, value: string, at: number, attachments: ShownAttachment[] = [], sent = value) {
    this.addUserMessage(messageId, value, at, attachments, this.executor === 'kimi');
    this.currentRun()!.useEngineStartOnStop = true;
    this.outgoing.push({ text: sent, messageId, at });
    this.touch(at);
  }

  /** The engine's id of a message sent from T3 (the `session/prompt` result). */
  receipt(engineId: string, messageId: string) {
    const index = this.outgoing.findIndex(entry => entry.messageId === messageId);
    if (this.executor === 'kimi') {
      if (this.kimiCancelledReceipts.delete(engineId)) {
        this.discardKimiPrompt(messageId);
        return false;
      }
      if (index < 0 && !this.runsById.has('run-' + messageId)) return false;
    }
    this.echoed.set(engineId, messageId);
    this.clearKimiPromptUnconfirmed(messageId);
    if (index >= 0) this.outgoing.splice(index, 1);
    if (!this.outgoing.length) this.kimiCancelledReceipts.clear();
    return true;
  }

  hasJournalMessage(engineId: string) {
    const message = this.messagesById.get(this.echoed.get(engineId) ?? engineId);
    return !!message && this.messageJournal.has(message);
  }

  prepareSendRetry(messageId: string) {
    this.echoed.set(messageId, messageId);
  }

  hasKimiPromptEcho(messageId: string) {
    const run = this.runsById.get('run-' + messageId);
    return run !== undefined && run.status !== 'queued';
  }

  markKimiPromptUnconfirmed(messageId: string, at: number) {
    const id = 'item-send-confirmation-' + messageId;
    const existing = this.item(id);
    if (existing) Object.assign(existing, {
      message: 'Atelier could not confirm whether it received this message. Check this chat before sending it again.',
      status: 'completed', updatedAt: iso(at), completedAt: iso(at),
    });
    else this.addItem({
      ...this.base(id, 'system_notice', 'completed', at, 'run-' + messageId),
      level: 'warning',
      message: 'Atelier could not confirm whether it received this message. Check this chat before sending it again.',
    });
    this.touch(at);
  }

  markKimiPromptPending(messageId: string, at: number) {
    const id = 'item-send-confirmation-' + messageId;
    if (!this.item(id)) this.addItem({
      ...this.base(id, 'system_notice', 'pending', at, 'run-' + messageId),
      level: 'warning',
      message: 'Atelier is waiting to confirm whether it received this message. Do not send it again until the chat updates.',
    });
    this.touch(at);
  }

  clearKimiPromptUnconfirmed(messageId: string) {
    const notice = this.item('item-send-confirmation-' + messageId);
    if (notice) this.removeItem(notice);
  }

  /** The send was not confirmed. Preserve the message and tell the person to check history before another attempt. */
  sendFailed(messageId: string, at: number, error?: unknown, afterReplay = false) {
    const index = this.outgoing.findIndex(entry => entry.messageId === messageId);
    if (index >= 0) this.outgoing.splice(index, 1);
    if (!this.outgoing.length) this.kimiCancelledReceipts.clear();
    const run = this.runsById.get('run-' + messageId);
    if (this.executor === 'kimi' && !run && !afterReplay) return;
    if (run && (run.status === 'running' || run.status === 'queued')) { run.status = 'failed'; run.completedAt = at; }
    const item = this.item('item-' + messageId);
    if (item?.status === 'pending' && item.type === 'user_message') this.settleItem(item, 'completed', at);
    const failure = providerFailure(error, 'transport_error', 'The message could not be sent.');
    const uncertain = afterReplay || failure.code === null || ['connecting', 'reconnecting', 'connection-interrupted', 'failed', 'request-timeout'].includes(failure.code);
    this.addItem({
      ...this.base('item-error-' + messageId, 'error', 'failed', at, run?.id ?? null),
      title: uncertain ? 'Delivery unconfirmed' : 'Message not sent',
      failure: uncertain
        ? { ...failure, message: 'Atelier could not confirm whether this message was sent. Check the conversation before trying again.' }
        : failure,
    });
    this.running = this.executor === 'kimi' && this.activeRunId() !== null;
    this.touch(at);
  }

  /** A user message from the engine: a new run starts with it, unless it is the echo of one sent from T3. */
  private userMessage(engineId: string, value: string, at: number, startsTurn = false, files: ShownFile[] = []) {
    const start = this.pendingTurnStart;
    this.pendingTurnStart = null;
    const known = this.echoed.get(engineId);
    const pending = this.outgoing.findIndex(entry => known ? entry.messageId === known : entry.text === value);
    if (known && pending >= 0) this.outgoing.splice(pending, 1);
    const messageId = known ?? (pending >= 0 ? this.outgoing.splice(pending, 1)[0].messageId : 'msg-' + engineId);
    this.clearKimiPromptUnconfirmed(messageId);
    this.echoed.set(engineId, messageId);
    if (startsTurn) {
      const authoringPrefix = isSecretaryThreadId(this.id) ? readSecretaryPromptPrefix(value)
        : this.pluginAuthoringPrefixes.find(prefix => value.startsWith(prefix));
      this.editableMessages.set(messageId, { engineId, authoringPrefix });
    }
    const run = this.runsById.get('run-' + messageId);
    if (run) {
      if (files.length) {
        const message = this.messagesById.get(messageId);
        if (message) {
          message.attachments = [...(message.attachments ?? []).filter(attachment => attachment.type === 'image'), ...files];
          const item = this.item('item-' + messageId);
          if (item) Object.assign(item, attachmentProjection(message.attachments));
        }
      }
      if (this.pendingStartJournal?.run === run) this.pendingStartJournal = null;
      const sendFailure = this.item('item-error-' + messageId);
      if (sendFailure && engineId === messageId) {
        this.removeItem(sendFailure);
        if (run.status === 'failed') {
          run.status = 'running';
          run.startedAt ??= at;
          run.completedAt = null;
          this.running = true;
        }
      }
      if (run.status === 'queued') {
        run.status = 'running';
        run.startedAt = run.requestedAt;
        const item = this.item('item-' + messageId);
        if (item) this.settleItem(item, 'completed', at);
      }
      if (run.status === 'running' || run.status === 'waiting') {
        run.lastJournalAt = Math.max(run.lastJournalAt ?? at, at);
      }
      if (start !== null && run.useEngineStartOnStop) {
        // The local send can precede process startup by tens of seconds.
        // Keep that visible start; interrupted turns use the engine start at turn/end.
        run.engineStartedAt = start;
      }
      return run;
    }
    const saved = this.promptTimes[engineId];
    const hasSavedSend = typeof saved === 'number' && Number.isFinite(saved) && saved > 0 && saved <= at;
    // Legacy journals have no local send time. The user message event is the
    // earliest durable evidence of this particular prompt.
    this.addUserMessage(messageId, value, hasSavedSend ? saved : at, files);
    const replayedRun = this.currentRun()!;
    replayedRun.lastJournalAt = at;
    if (hasSavedSend) {
      replayedRun.useEngineStartOnStop = true;
      if (start !== null) replayedRun.engineStartedAt = start;
    }
    return replayedRun;
  }

  private addUserMessage(messageId: string, value: string, at: number, attachments: ShownAttachment[] = [], queued = false) {
    if (isSecretaryThreadId(this.id)) {
      const prefix = readSecretaryPromptPrefix(value);
      if (prefix) value = value.slice(prefix.length);
    }
    // The journal keeps the full first prompt for the harness. The message bubble shows the user's words.
    if (this.pluginAuthoringPrefixes.length && this.userMessageCount() === 0) {
      const authoringPrefix = this.pluginAuthoringPrefixes.find(prefix => value.startsWith(prefix));
      this.pluginCreator = this.pluginCreator === true || authoringPrefix !== undefined;
      if (authoringPrefix) value = value.slice(authoringPrefix.length);
    }
    if (!queued) {
      this.settledByGuess = false;
      if (this.stopRequested === true) this.stopRequested = false;
      if (this.pendingStartJournal) {
        this.pendingStartJournal.run.lastJournalAt = this.pendingStartJournal.previous;
        this.pendingStartJournal = null;
      }
      // One run works at a time: the run this turn's start reopened was closed, and a run the engine never
      // closed ends where the next message begins (T3 shows any open run as working).
      if (this.reopened) { this.reopened.run.status = this.reopened.status; this.reopened.run.completedAt = this.reopened.completedAt; this.reopened = null; }
      const previous = this.currentRun();
      if (previous?.status === 'running' || previous?.status === 'waiting') {
        previous.status = 'completed';
        previous.completedAt = this.inferredEnd(previous, at);
      }
    }
    const model = this.modelConfirmed ? this.model : undefined;
    if (model === undefined) this.runsWithoutModel = true;
    const run: Run = { id: 'run-' + messageId, ordinal: this.runs.length + 1, model, userMessageId: messageId, status: queued ? 'queued' : 'running', requestedAt: at, startedAt: queued ? null : at, completedAt: null };
    this.runs.push(run);
    this.runsById.set(run.id, run);
    // A stream notification can precede the durable user message that creates its run.
    if (!this.isKimiJournal()) this.linkLiveItems(run, String(run.ordinal));
    this.addMessage({ id: messageId, runId: run.id, role: 'user', text: value, streaming: false, createdAt: at, updatedAt: at, ...(attachments.length ? { attachments } : {}) });
    this.addItem({
      ...this.base('item-' + messageId, 'user_message', queued ? 'pending' : 'completed', at, run.id),
      createdBy: 'user', creationSource: 'web', messageId, inputIntent: queued ? 'queued_turn' : 'turn_start', text: value, ...attachmentProjection(attachments),
    });
    this.running = true;
  }

  private assistantText(key: string, messageId: string, value: string, at: number, parentItemId: string | null, run: Run | null, interrupted: boolean, journal: MessageJournal) {
    if (run?.status === 'interrupted' && run.completedAt !== null && this.stopTimes[String(run.ordinal)] !== undefined) at = Math.min(at, run.completedAt);
    const found = [...this.live.entries()].find(([, live]) => live.key === key);
    const part = found?.[1].parts.text;
    if (found && part) this.consumeLivePart(found[0], 'text');
    if (found) {
      const noticeId = this.streamGapNotices.get(found[0]);
      const notice = noticeId ? this.item(noticeId) : undefined;
      if (notice) this.removeItem(notice);
      this.streamGaps.delete(found[0]);
      this.streamGapNotices.delete(found[0]);
    }
    const id = part?.itemId ?? 'item-a-' + messageId;
    const existing = this.item(id);
    if (!value) {
      if (existing) this.removeItem(existing);
      if (parentItemId) this.markSubagentChanged(parentItemId);
      return;
    }
    const msgId = 'msg-a-' + messageId;
    if (existing) {
      Object.assign(existing, { text: value, messageId: msgId });
      this.settleItem(existing, 'completed', at);
    } else if (!this.item('item-a-' + messageId)) {
      this.addItem({ ...this.base(id, 'assistant_message', 'completed', at, run?.id ?? null, parentItemId), messageId: msgId, text: value, streaming: false });
    }
    // A child assistant message belongs to the Task inspector. Putting it in `messages` as well would make
    // T3 render it as a second, top-level answer instead of work performed inside the subagent.
    if (!parentItemId) {
      const existingMessage = this.messagesById.get(msgId);
      const message: Message = existingMessage ?? { id: msgId, runId: run?.id ?? null, role: 'assistant', text: value, streaming: false, interrupted, createdAt: at, updatedAt: at };
      if (existingMessage) Object.assign(message, { text: value, streaming: false, interrupted, updatedAt: at });
      else this.addMessage(message);
      this.messageJournal.set(message, journal);
    }
    if (parentItemId) this.markSubagentChanged(parentItemId);
  }

  private assistantReasoning(key: string, messageId: string, value: string, at: number, parentItemId: string | null, runId: string | null) {
    const found = [...this.live.entries()].filter(([, live]) => live.key === key && live.parts.reasoning);
    const part = found[0]?.[1].parts.reasoning;
    for (const [attempt, entry] of found) {
      const candidate = entry.parts.reasoning;
      this.consumeLivePart(attempt, 'reasoning');
      if (candidate && candidate !== part) {
        const duplicate = this.item(candidate.itemId);
        if (duplicate) this.removeItem(duplicate);
      }
    }
    const id = part?.itemId ?? 'item-r-' + messageId;
    const existing = this.item(id);
    if (!value) {
      if (existing) this.removeItem(existing);
      return;
    }
    if (existing) {
      Object.assign(existing, { text: value });
      this.settleItem(existing, 'completed', at);
    } else if (!this.item('item-r-' + messageId)) {
      this.addItem({ ...this.base(id, 'reasoning', 'completed', at, runId, parentItemId), text: value, streaming: false });
    }
  }

  private consumeLivePart(attempt: string, kind: 'text' | 'reasoning') {
    const live = this.live.get(attempt);
    if (!live) return;
    delete live.parts[kind];
    if (!live.parts.text && !live.parts.reasoning) {
      this.live.delete(attempt);
      this.retired.add(attempt);
    }
  }

  /** A provider-native child names the native Task/Agent call; T3 items name their projected parent. */
  private parentItem(data: Record<string, any>): string | null {
    const parentCallId = text(data.parentCallId);
    // Claude tool-use ids are native session ids, independent of HoH's turn counter. A subagent may finish
    // after another turn was opened, so a turn-qualified lookup would silently flatten that late event.
    return parentCallId ? this.toolInputs.get(parentCallId)?.itemId ?? null : null;
  }

  private subagentReport(item: Item): string {
    const result = visibleSubagentResult(item.subagentResult);
    if (result) return result;
    const childMessages = [...(this.childrenByParent.get(item.id) ?? [])]
      .filter(child => child.type === 'assistant_message')
      .map(child => text(child.text).trim())
      .filter(Boolean);
    return visibleSubagentResult(childMessages.join('\n\n'));
  }

  private markSubagentChanged(parentItemId: string) {
    const parent = this.item(parentItemId);
    if (!parent || !isSubagentCall(parent) || this.changedSubagents.has(parent)) return;
    if (this.changedSubagents.size) {
      // A nested Task's output can be embedded in its parent's output. Fold either end of
      // that link in event order, even when nobody read a snapshot between the two changes.
      const outer = this.item(parent.parentItemId);
      if (outer && this.changedSubagents.delete(outer)) this.refreshSubagent(outer);
      for (const child of this.childrenByParent.get(parent.id) ?? []) {
        if (this.changedSubagents.delete(child)) this.refreshSubagent(child);
      }
    }
    this.changedSubagents.add(parent);
  }

  /** Fold a burst of child events once, when a timeline reader needs their transcript. */
  private refreshSubagent(parent: Item) {
    const sections = [...(this.childrenByParent.get(parent.id) ?? [])]
      .sort((a, b) => a.ordinal - b.ordinal)
      .map(item => {
        if (item.type === 'assistant_message') return text(item.text).trim();
        const state = itemIsOpen(item.status) ? 'running' : item.status === 'completed' || item.status === 'idle' ? 'done' : item.status;
        let label = text(item.toolName);
        if (item.type === 'command_execution') label = `Command: ${text(item.input)}`;
        else if (item.type === 'file_change') label = `File: ${text(item.fileName)}`;
        else if (item.type === 'file_search') label = `Search: ${text(item.pattern)}`;
        else if (item.type === 'web_search') label = `Web: ${Array.isArray(item.patterns) ? item.patterns.join(', ') : ''}`;
        else if (!label) label = item.type.replaceAll('_', ' ');
        const result = text(item.subagentOutput ?? item.output).trim();
        return [`[${state}] ${label}`.trim(), result].filter(Boolean).join('\n');
      })
      .filter(Boolean);
    const result = visibleSubagentResult(parent.subagentResult);
    if (result) sections.push(`Result\n${result}`);
    const transcript = sections.join('\n\n');
    if (transcript.length <= 20_000) parent.output = transcript;
    else {
      // Preserve orientation plus the latest work and authoritative result. Keeping only the prefix makes
      // a long early Read/Bash erase the very information the folded row exists to expose.
      const marker = '\n\n… earlier subagent output truncated …\n\n';
      const headSize = 8_000;
      parent.output = transcript.slice(0, headSize) + marker + transcript.slice(-(20_000 - headSize - marker.length));
    }
  }

  private updateCodexSubagent(value: unknown, at: number): boolean {
    const update = record(value);
    const id = text(update.id);
    if (!id || id.length > 256) return false;
    const previous = this.codexSubagents.get(id);
    const status = NATIVE_SUBAGENT_STATUSES.find(status => status === update.status) ?? previous?.status;
    if (!status) return false;
    const time = iso(at);
    const reopened = previous !== undefined && !itemIsOpen(previous.status) && itemIsOpen(status);
    const prompt = text(update.prompt).trim().slice(0, 4_096) || previous?.prompt || '';
    this.codexSubagents.set(id, {
      id: 'subagent-codex-' + id,
      runId: reopened || !previous ? this.currentRun()?.id ?? null : previous.runId,
      status,
      title: text(update.title).trim().slice(0, 300) || previous?.title || prompt.split('\n')[0].slice(0, 100) || null,
      model: text(update.model).trim() || previous?.model || null,
      prompt,
      result: text(update.result).trim() || (reopened ? null : previous?.result ?? null),
      startedAt: reopened || !previous ? time : previous.startedAt,
      completedAt: itemIsOpen(status) ? null : previous?.completedAt ?? time,
      updatedAt: time,
    });
    return true;
  }

  private toolCall(data: Record<string, any>, at: number, runId: string | null) {
    const rawId = text(data.callId); if (!rawId) return;
    const callId = String(data.turn ?? '') + ':' + rawId;
    if (this.calls.has(callId)) return;
    const name = text(data.name); const args = argumentsOf(data.arguments);
    const id = 'item-tool-' + callId.replace(/[^A-Za-z0-9_.:-]/g, '_');
    const parentItemId = this.parentItem(data);
    if (name === 'ExitPlanMode' && text(args.plan).trim()) {
      const markdown = text(args.plan).trim();
      const planId = 'plan-' + callId.replace(/[^A-Za-z0-9_.:-]/g, '_');
      for (const plan of this.plans) {
        if (plan.status === 'active') plan.status = 'superseded';
      }
      this.plans.push({ id: planId, threadId: this.id, runId, nodeId: NODE_ID, kind: 'proposed_plan', status: 'active', markdown });
      this.addItem({ ...this.base(id, 'proposed_plan', 'completed', at, runId, parentItemId), planId, markdown, streaming: false });
      return;
    }
    const path = text(args.file_path ?? args.path ?? args.filePath ?? args.notebook_path);
    const kind = toolKind(name);
    let item: Item;
    if (kind === 'command') item = { ...this.base(id, 'command_execution', 'running', at, runId, parentItemId), input: text(args.command ?? args.cmd) || name };
    else if (kind === 'write' && path.trim()) {
      const newStr = text(args.new_string ?? args.new_str ?? args.content ?? args.file_text);
      const oldStr = text(args.old_string ?? args.old_str);
      item = { ...this.base(id, 'file_change', 'running', at, runId, parentItemId), fileName: path.trim(), ...(newStr ? { newStr } : {}), ...(oldStr ? { oldStr } : {}) };
    } else if (kind === 'search') {
      const pattern = text(args.pattern ?? args.query ?? args.path);
      item = { ...this.base(id, 'file_search', 'running', at, runId, parentItemId), ...(pattern ? { pattern } : {}) };
    } else if (kind === 'web') {
      const pattern = text(args.query ?? args.url);
      item = { ...this.base(id, 'web_search', 'running', at, runId, parentItemId), ...(pattern ? { patterns: [pattern] } : {}) };
    } else {
      const taskTitle = ['agent', 'task'].includes(name.trim().toLowerCase())
        ? (text(args.description).trim() || text(args.prompt).trim()).replace(/\s+/g, ' ').slice(0, 160)
        : '';
      item = { ...this.base(id, 'dynamic_tool', 'running', at, runId, parentItemId), toolName: name.trim() || null, input: args, ...(taskTitle ? { title: taskTitle } : {}) };
    }
    this.calls.set(callId, id);
    this.toolInputs.set(rawId, { name, args, itemId: id });
    this.addItem(item);
    if (parentItemId) this.markSubagentChanged(parentItemId);
  }

  private toolResult(message: Record<string, any>, turn: unknown, at: number) {
    const rawId = text(message.toolCallId);
    const id = this.calls.get(String(turn ?? '') + ':' + rawId) ?? this.toolInputs.get(rawId)?.itemId;
    const item = id ? this.item(id) : undefined;
    if (!item) return;
    const output = contentText(message.content) || text(message.content);
    const failed = message.isError === true;
    if (isSubagentCall(item)) {
      item.subagentResult = output;
    } else if (item.type === 'command_execution') {
      const match = Array.from(output.matchAll(/\[(?:Command finished with exit code|shell exited: code)\s+(-?\d+)\]/gi)).at(-1);
      const exitCode = match ? Number(match[1]) : undefined;
      Object.assign(item, {
        ...boundedToolOutput(output, TOOL_DETAIL_OUTPUT_LIMIT),
        ...(exitCode === undefined ? {} : { exitCode }),
        ...(failed || (exitCode ?? 0) !== 0 ? { outputIndicatesFailure: true } : {}),
      });
      if (output.length > TOOL_DETAIL_OUTPUT_LIMIT) this.fullToolOutputs.set(item.id, output);
    } else if (item.type === 'dynamic_tool') {
      Object.assign(item, boundedToolOutput(output, TOOL_DETAIL_OUTPUT_LIMIT));
      if (output.length > TOOL_DETAIL_OUTPUT_LIMIT) this.fullToolOutputs.set(item.id, output);
    } else if (item.type === 'file_search') {
      const bounded = boundedToolOutput(output, TOOL_DETAIL_OUTPUT_LIMIT);
      Object.assign(item, bounded, { results: fileSearchResults(bounded.output) });
      if (output.length > TOOL_DETAIL_OUTPUT_LIMIT) this.fullToolOutputs.set(item.id, output);
    }
    if (item.parentItemId) item.subagentOutput = output;
    this.settleItem(item, failed ? 'failed' : 'completed', at);
    if (isSubagentCall(item)) this.markSubagentChanged(item.id);
    if (item.parentItemId) this.markSubagentChanged(item.parentItemId);
  }

  private backgroundJobRegistered(data: Record<string, any>, at: number, runId: string | null) {
    const jobId = text(data.jobId);
    if (!jobId) return;
    const known = this.backgroundJobs.get(jobId);
    if (known && this.item(known)) return;
    const id = `background-job:${encodeURIComponent(jobId)}`;
    const label = text(data.label).trim() || 'Background work';
    const item = {
      ...this.base(id, 'dynamic_tool', 'running', at, runId, null),
      toolName: 'Background job', title: label, input: label, jobId,
      jobKind: text(data.kind) || 'job',
    };
    this.backgroundJobs.set(jobId, id);
    this.addItem(item);
  }

  private backgroundJobSettled(data: Record<string, any>, at: number, runId: string | null) {
    const jobId = text(data.jobId);
    if (!jobId) return;
    this.backgroundJobRegistered(data, Number(data.startedAt) || at, runId);
    const itemId = this.backgroundJobs.get(jobId);
    const item = itemId ? this.item(itemId) : undefined;
    if (!item) return;
    const status = text(data.status);
    const terminal: Status = status === 'completed' ? 'completed' : status === 'killed' ? 'cancelled' : 'failed';
    const detail = text(data.detail).trim();
    item.output = detail || (terminal === 'completed' ? 'Background work completed.' : terminal === 'cancelled' ? 'Background work stopped.' : 'Background work failed.');
    item.outputIndicatesFailure = terminal === 'failed';
    this.settleItem(item, terminal, at);
  }

  private updateUsage(rawUsage: unknown, at: number, run: Run | null | undefined = this.currentRun()) {
    const usage = record(rawUsage);
    const count = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null;
    const input = count(usage.inputTokens); const created = count(usage.cacheCreationInputTokens); const cached = count(usage.cacheReadInputTokens); const output = count(usage.outputTokens); const max = count(usage.maxTokens);
    if (input !== null && created !== null && cached !== null && output !== null) {
      const inputTokens = input + created + cached;
      const usedTokens = inputTokens + output;
      if (!Number.isSafeInteger(usedTokens)) return;
      this.peakContextTokens = Math.max(this.peakContextTokens ?? 0, usedTokens);
      if (run && run.status !== 'queued') {
        const maxTokens = max !== null && max > 0 ? max : run.tokenUsage?.maxTokens;
        run.cacheCreationTokens = created;
        run.tokenUsage = { usedTokens, ...(maxTokens ? { maxTokens } : {}), inputTokens, cachedInputTokens: cached, outputTokens: output, reasoningOutputTokens: 0, updatedAt: iso(at) };
      }
    }
  }

  private recordReportedCost(data: Record<string, unknown>, seq: number): boolean {
    if (data.harness !== 'claude') return false;
    const telemetry = record(data.record);
    const payload = record(telemetry.payload);
    const provenance = record(telemetry.provenance);
    const total = payload.totalCostUsd;
    const launchId = text(provenance.launchId);
    const sessionId = text(provenance.nativeSessionId);
    if (payload.kind !== 'result-usage' || !launchId || !sessionId
      || typeof total !== 'number' || !Number.isFinite(total) || total < 0) return false;
    this.reportedCosts.set(seq, { ledger: JSON.stringify([launchId, sessionId]), source: text(provenance.sourceId), total });
    this.reportedCostChanged = true;
    return true;
  }

  projectStats(): HomeProjectStats {
    if (this.reportedCostChanged) {
      const ledgers = new Map<string, number>();
      const sources = new Set<string>();
      let reportedCostUsd: number | undefined;
      // A live result can arrive before replay reaches older pages. Fold cumulative amounts
      // in journal order, counting each provider result once and treating a drop as a reset.
      for (const [, { ledger, source, total }] of [...this.reportedCosts].sort(([a], [b]) => a - b)) {
        const key = JSON.stringify([ledger, source]);
        if (source && sources.has(key)) continue;
        if (source) sources.add(key);
        const previous = ledgers.get(ledger) ?? 0;
        reportedCostUsd = (reportedCostUsd ?? 0) + (total >= previous ? total - previous : total);
        ledgers.set(ledger, total);
      }
      this.reportedCostUsd = reportedCostUsd;
      this.reportedCostChanged = false;
    }
    return { prompts: this.echoed.size, peakContextTokens: this.peakContextTokens, reportedCostUsd: this.reportedCostUsd };
  }

  private endTurn(reason: string, at: number, error?: unknown, cause?: unknown, rawUsage?: unknown, journalRun?: Run | null) {
    this.runningInteractionMode = null;
    this.reopened = null; this.pendingStartJournal = null;
    const latest = this.currentRun();
    const run = journalRun === undefined ? latest : journalRun;
    const stopAt = run && this.stopTimes[String(run.ordinal)];
    const stopRequested = this.stopRequested;
    const abortCause = reason === 'aborted' ? record(cause).kind : undefined;
    const userStopped = stopRequested || abortCause === 'user';
    const interruptedOnShutdown = abortCause === 'disposed' && !userStopped;
    if (userStopped && run && typeof stopAt === 'number' && Number.isFinite(stopAt)) {
      at = Math.max(run.engineStartedAt ?? run.startedAt ?? run.requestedAt, Math.min(at, stopAt));
    }
    const status: RunStatus = reason === 'aborted' || reason === 'interrupted' || (stopRequested && reason !== 'error') ? 'interrupted' : reason === 'error' ? 'failed' : 'completed';
    if (stopRequested) this.stopRequested = false;
    const open = run?.status === 'running' || run?.status === 'waiting';
    const correctingGuess = (run?.status === 'interrupted' || run?.status === 'completed') && this.settledByGuess
      && (status === 'completed' || journalRun === run || interruptedOnShutdown);
    const closing = !!run && (journalRun === run || open || correctingGuess || abortCause === 'user');
    if (correctingGuess && run) {
      const notice = this.item('item-interrupted-' + run.id);
      if (notice) this.removeItem(notice);
    }
    if (run && closing) {
      if (status === 'interrupted' && run.engineStartedAt !== undefined) {
        run.startedAt = run.engineStartedAt;
        const message = this.messagesById.get(run.userMessageId);
        const item = this.item('item-' + run.userMessageId);
        if (message) { message.createdAt = run.engineStartedAt; message.updatedAt = run.engineStartedAt; }
        if (item) Object.assign(item, { startedAt: iso(run.engineStartedAt), completedAt: iso(run.engineStartedAt), updatedAt: iso(run.engineStartedAt) });
      }
      run.status = status; run.completedAt = at;
      run.interruptedOnShutdown = interruptedOnShutdown;
    }
    this.updateUsage(rawUsage, at, run);
    // T3 uses the final answer's update time for earlier runs. Advance it to the
    // durable turn/end, so later turns cannot change the displayed duration.
    const answer = closing && run ? [...(this.itemsByRun.get(run.id) ?? [])].findLast(item => item.type === 'assistant_message' && !item.parentItemId) : undefined;
    if (answer) answer.updatedAt = iso(at);
    const answerMessage = answer && this.messagesById.get(answer.messageId);
    if (answerMessage) answerMessage.updatedAt = at;
    const subagents = new Set<Item>();
    for (const item of this.openItems) {
      if ((item.type === 'user_message' && item.inputIntent === 'queued_turn') || this.deferredRequestIds.has(item.requestId)) continue;
      if (item.type === 'secret_request' && item.secretStatus === 'pending') item.secretStatus = 'cancelled';
      this.settleItem(item, item.type === 'assistant_message' || status === 'completed' ? 'completed' : 'interrupted', at);
      let agent = isSubagentCall(item) ? item : this.item(item.parentItemId);
      while (agent && isSubagentCall(agent) && !subagents.has(agent)) {
        subagents.add(agent);
        agent = this.item(agent.parentItemId);
      }
    }
    // A child is registered after its parent. Update from the leaves so each enclosing
    // Task can embed its child's settled transcript even if a snapshot folded it mid-turn.
    for (const agent of [...subagents].sort((a, b) => b.ordinal - a.ordinal)) this.markSubagentChanged(agent.id);
    for (const live of this.live.values()) this.retired.add(live.attemptId);
    for (const [attempt, noticeId] of this.streamGaps) {
      const notice = this.item(noticeId);
      if (!notice) {
        this.streamGaps.delete(attempt);
        this.streamGapNotices.delete(attempt);
        continue;
      }
      if (run && notice.runId !== run.id) continue;
      Object.assign(notice, {
        message: 'Live updates ended before the complete response was available in the journal.',
        status: 'completed', updatedAt: iso(at), completedAt: iso(at),
      });
      this.streamGaps.delete(attempt);
    }
    // Keep settled parts until their durable assistant/message replaces them. Stop may
    // publish turn/end before that message; discarding the mapping duplicates the answer.
    for (const request of this.requests) if (request.status === 'pending' && !this.deferredRequestIds.has(request.id)) { request.status = 'cancelled'; request.resolvedAt = at; }
    // Mark only an explicit Stop: the click supplies it live and the engine's user cause
    // reconstructs it from the journal after a restart.
    if (status === 'interrupted' && userStopped && run && !this.item('item-stop-' + run.id)) {
      this.clearStopRequest(run.id, at);
      this.addItem({
        ...this.base('item-stop-' + run.id, 'run_interrupt_result', 'completed', at, run.id),
        message: 'Stopped by user',
      });
    }
    if (run && status !== 'interrupted') this.clearStopRequest(run.id, at);
    if (closing && status === 'interrupted' && !userStopped && run && !this.item('item-stop-' + run.id) && !this.item('item-interrupted-' + run.id)) {
      this.addItem({
        ...this.base('item-interrupted-' + run.id, 'system_notice', 'completed', at, run.id),
        message: 'Interrupted',
      });
    }
    // T3's own form and words for a failed turn (packages/provider-core/src/server/failure.ts `makeProviderFailureTurnItem`).
    if (reason === 'error') {
      const failure = providerFailure(error, 'provider_error', 'Provider turn failed.');
      this.addItem({
        ...this.base('item-error-' + this.ordinal, 'error', 'failed', at, run?.id ?? null),
        title: failure.class === 'usage_limit' ? 'Usage limit reached' : 'Provider error',
        failure,
      });
    }
    this.running = journalRun !== undefined && latest !== run && (latest?.status === 'queued' || latest?.status === 'running' || latest?.status === 'waiting');
  }

  clearClaudeSubagentTasks() {
    const hadTasks = this.claudeNativeTasks.size > 0;
    this.claudeNativeTasks.clear();
    this.currentClaudeTaskLaunch = null;
    return hadTasks;
  }

  liveClaudeSubagentTask(subagentId: unknown, runId: unknown) {
    if (this.executor !== 'claude' || this.builtin || typeof runId !== 'string'
      || typeof subagentId !== 'string' || !subagentId.startsWith(CLAUDE_SUBAGENT_PREFIX)) return;
    const item = this.item(subagentId.slice(CLAUDE_SUBAGENT_PREFIX.length));
    if (!item || item.runId !== runId || !this.rootSubagents.has(item)) return;
    // Only a live task_started for this launch and tool call enters the map.
    return this.claudeNativeTasks.get(item.id);
  }

  private applyClaudeTaskTelemetry(data: Record<string, any>, at: number, liveEvent: boolean) {
    if (data.harness !== 'claude') return false;
    const value = record(data.record);
    const provenance = record(value.provenance);
    const launchId = text(provenance.launchId);
    if (!launchId || this.nativeSessionId === null || provenance.nativeSessionId !== this.nativeSessionId) return false;
    const payload = record(value.payload);
    const update = record(payload.update);
    const updated = payload.kind === 'background-task-updated';
    if (!updated && payload.kind !== 'background-task') return false;
    const task = updated ? payload : record(update.task);
    const taskId = text(task.taskId);
    const toolUseId = text(task.toolUseId);
    const runId = text(task.runId) || null;
    if (!taskId) return false;

    if (!updated && update.subtype === 'task_started') {
      const itemId = this.toolInputs.get(toolUseId)?.itemId;
      const item = itemId ? this.item(itemId) : undefined;
      if (!liveEvent || task.taskType !== 'local_agent' || !toolUseId || !item || !isSubagentCall(item)) return false;
      if (this.currentClaudeTaskLaunch !== launchId) {
        this.claudeNativeTasks.clear();
        this.currentClaudeTaskLaunch = launchId;
      }
      const previous = this.claudeNativeTasks.get(item.id);
      if (previous && (previous.taskId !== taskId || previous.runId !== runId || previous.toolUseId !== toolUseId)) {
        this.claudeNativeTasks.delete(item.id);
      } else {
        this.claudeNativeTasks.set(item.id, { taskId, toolUseId, runId });
      }
      return true;
    }

    if (launchId !== this.currentClaudeTaskLaunch) return false;
    const status = text(updated ? record(payload.patch).status : update.status);
    const outcome = status === 'completed' || status === 'failed' ? status
      : ['stopped', 'killed', 'cancelled', 'canceled', 'interrupted'].includes(status) ? 'interrupted'
      : update.subtype === 'task_notification' ? undefined : null;
    if (outcome === null) return false;
    const matches = [...this.claudeNativeTasks].filter(([, active]) =>
      taskId === active.taskId && (!runId || runId === active.runId) && (!toolUseId || toolUseId === active.toolUseId));
    for (const [itemId] of matches) {
      this.claudeNativeTasks.delete(itemId);
      const item = matches.length === 1 ? this.item(itemId) : undefined;
      if (item && outcome) this.settleItem(item, outcome, at);
    }
    return matches.length > 0;
  }

  /** One durable session event of the engine (`session/events` or `session.event`). Returns whether it changed the thread. */
  applyEvent(event: { seq?: unknown; type?: unknown; time?: unknown; data?: unknown }, acceptEngineTitle = false, liveEvent = false): boolean {
    const seq = event?.seq as number;
    if (!Number.isSafeInteger(seq) || this.seen.has(seq)) return false;
    this.seen.add(seq);
    const at = typeof event.time === 'number' && event.time > 0 ? event.time : Date.now();
    const data = record(event.data);
    if (event.type === 'plugin:hoh-external-harness/telemetry') {
      const taskChanged = this.applyClaudeTaskTelemetry(data, at, liveEvent);
      return this.recordReportedCost(data, seq) || taskChanged;
    }
    if (event.type === 'plugin:external-harness/goal') {
      // Forked chat history retains the record, but its native binding is cleared.
      if (this.nativeSessionId === null || data.nativeSessionId !== this.nativeSessionId) return false;
      this.goal = readGoal(data.goal);
      return true;
    }
    if (event.type === 'plugin:hoh-external-harness/subagent') {
      return data.harness === 'codex' && this.updateCodexSubagent(data.update, at);
    }
    if (event.type === 'session/end-seed' && data.inherited === true) {
      // The seed describes work in the source chat. The new chat has no live child processes yet.
      let changed = false;
      for (const agent of this.codexSubagents.values()) {
        if (!itemIsOpen(agent.status)) continue;
        agent.status = 'interrupted';
        agent.completedAt = agent.updatedAt = iso(at);
        changed = true;
      }
      return changed;
    }
    if (event.type === 'plugin:external-harness/session') {
      const nativeSessionId = text(data.nativeSessionId) || null;
      const goalCleared = nativeSessionId !== this.nativeSessionId && this.goal !== null;
      if (nativeSessionId !== this.nativeSessionId) {
        this.clearClaudeSubagentTasks();
        this.nativeSessionId = nativeSessionId;
        this.goal = null;
      }
      if (data.harness !== 'kimi') return goalCleared;
      const model = text(data.model) || this.kimiJournalModel || 'default';
      this.kimiJournalModel = model;
      const turn = this.journalTurn;
      if (!turn || turn.kimiRequestedModel) return goalCleared;
      for (const run of turn.runs) run.model = model;
      return goalCleared || turn.runs.length > 0;
    }
    if (event.type === 'plugin:external-harness/kimi-turn-model') {
      const turn = this.journalTurn;
      const model = text(data.model);
      if (!turn || turn.id !== data.turn || !model) return false;
      turn.kimiRequestedModel = model;
      for (const run of turn.runs) run.model = model;
      return turn.runs.length > 0;
    }
    if (event.type === 'plugin:external-harness/kimi-inbox-cancelled') {
      if (this.executor !== 'kimi' || !Array.isArray(data.messageIds)) return false;
      const discarded = new Set<string>();
      for (const id of data.messageIds) {
        const engineId = text(id);
        const localId = this.echoed.get(engineId);
        if (localId && this.runsById.get('run-' + localId)?.status === 'queued') discarded.add(localId);
        else if (engineId && !localId && this.outgoing.length) {
          this.kimiCancelledReceipts.add(engineId);
          if (this.kimiCancelledReceipts.size > 64) {
            const oldest = this.kimiCancelledReceipts.values().next().value;
            if (oldest !== undefined) this.kimiCancelledReceipts.delete(oldest);
          }
        }
      }
      return this.discardKimiPrompts(discarded);
    }
    if (event.type === 'session/title') {
      if (!acceptEngineTitle || data.source?.kind === 'fallback') return false;
      const title = data.source?.kind === 'user' ? text(data.title).trim() : shortGeneratedTitle(data.title);
      if (!title || (title === this.title && !this.automaticTitlePending) || isAttachmentBootstrapTitle(title)) return false;
      this.title = title;
      this.automaticTitlePending = false;
      return true;
    }
    if (event.type === 'plugin:external-harness/title-route') {
      // A fork can contain its parent's records. Only our own record signals readiness.
      if (data.sessionId === this.id && data.executor === 'codex') {
        this.latestCodexTitleRouteSeq = Math.max(this.latestCodexTitleRouteSeq, seq);
      }
      return false;
    }
    if (event.type === 'plugin:hoh-window/chat-title') return false;
    const turn = this.journalTurn;
    const kimiJournal = this.isKimiJournal();
    const kimiTurnEnd = event.type === 'turn/end' && kimiJournal;
    if (kimiTurnEnd && turn && turn.id !== data.turn) return false;
    const outputRun = kimiJournal && turn ? this.kimiTurnRun(data.turn) : this.currentRun() ?? null;
    // Keep the last durable event of an open run for legacy histories missing turn/end.
    // A new user message/start can belong to the next run, so do not assign it here.
    if (outputRun && (outputRun.status === 'running' || outputRun.status === 'waiting')
      && !['turn/start', 'user/message', 'agent/inbox/spliced', 'working-directory/change'].includes(String(event.type))) {
      outputRun.lastJournalAt = Math.max(outputRun.lastJournalAt ?? at, at);
    }
    // An answer, tool call or turn end confirms that a pending start continued this run.
    if (this.pendingStartJournal && ['assistant/message', 'tool/call', 'turn/end'].includes(String(event.type))) {
      this.pendingStartJournal = null;
    }
    // A start precedes its user message. Do not reopen the previous run until an actual
    // continuation (rather than a new prompt) arrives.
    if (this.reopened && !kimiTurnEnd && ['assistant/message', 'tool/call', 'turn/end'].includes(String(event.type))) {
      this.reopened.run.status = 'running'; this.reopened.run.completedAt = null; this.reopened = null;
    }
    switch (event.type) {
      // Not shown in the chat: the folder decides which T3 project the chat belongs to.
      case 'working-directory/change':
        if (text(data.cwd)) this.cwd = text(data.cwd);
        return false;
      case 'agent/inbox/spliced':
        for (const message of Array.isArray(data.inserted) ? data.inserted : []) {
          const inserted = record(message);
          if (inserted.source?.kind !== 'user' || !text(inserted.id)) continue;
          this.userMessage(text(inserted.id), contentText(inserted.content), at, false, journalFiles(inserted.content).map(({ file }) => file));
        }
        break;
      case 'user/message': {
        if (data.source?.kind !== 'user' || !text(data.id)) return false;
        const run = this.userMessage(text(data.id), contentText(data.content), at, this.pendingTurnStart !== null, journalFiles(data.content).map(({ file }) => file));
        if (run) {
          const message = this.messagesById.get(run.userMessageId);
          if (message) {
            const hasImage = Array.isArray(data.content) && data.content.some(block => block?.type === 'image');
            this.messageJournal.set(message, { seq, turn, hasImage });
          }
          turn?.runs.push(run);
          if (kimiJournal && turn) this.linkLiveItems(run, String(turn.id), true);
          const model = turn?.kimiRequestedModel ?? this.kimiJournalModel;
          if (model) run.model = model;
        }
        break;
      }
      case 'turn/start': {
        this.pendingTurnStart = at;
        this.journalTurn = { id: data.turn, runs: [] };
        if (data.turn != null) this.journalTurnsById.set(data.turn, this.journalTurn);
        // A turn without a message of its own continues the last run; a message, when it follows, starts its own.
        const run = kimiJournal ? undefined : this.currentRun();
        if (run && (run.status === 'running' || run.status === 'waiting')) {
          if (!this.pendingStartJournal || this.pendingStartJournal.run !== run) {
            this.pendingStartJournal = { run, previous: run.lastJournalAt };
          }
          run.lastJournalAt = Math.max(run.lastJournalAt ?? at, at);
        }
        if (run && run.status !== 'running' && run.status !== 'waiting') {
          this.reopened = { run, status: run.status, completedAt: run.completedAt };
        }
        this.running = true; this.settledByGuess = false;
        break;
      }
      case 'turn/usage':
      case 'plugin:hoh/context-usage': this.updateUsage(data.usage, at, outputRun); break;
      case 'turn/end': {
        this.pendingTurnStart = null;
        this.journalTurn = null;
        const reason = record(data.reason);
        if (turn) turn.outcome = { seq, reason: text(reason.kind) };
        if (reason.kind === 'completed') {
          this.latestTitleCompletionSeq = Math.max(this.latestTitleCompletionSeq, seq);
        }
        const run = kimiTurnEnd ? turn?.runs.at(-1) ?? null : undefined;
        if (run && !(reason.kind === 'aborted' && record(reason.reason).kind === 'user')) this.clearStopTime(run.ordinal);
        this.endTurn(text(reason.kind), at, reason.error, reason.reason, data.usage, run);
        this.engineRunning = false; this.settledByGuess = false;
        break;
      }
      case 'assistant/message': {
        const message = record(data.message);
        if (!text(message.id)) return false;
        const parentItemId = this.parentItem(data);
        const key = String(data.turn ?? '') + ':' + String(data.step ?? '') + (text(data.parentCallId) ? ':' + text(data.parentCallId) : '');
        this.assistantReasoning(key, text(message.id), contentReasoning(message.content), at, parentItemId, outputRun?.id ?? null);
        const messageTurn = data.turn == null ? turn : this.journalTurnsById.get(data.turn) ?? turn;
        this.assistantText(key, text(message.id), contentText(message.content), at, parentItemId, outputRun, data.interrupted === true, { seq, turn: messageTurn });
        break;
      }
      case 'tool/call': this.toolCall(data, at, outputRun?.id ?? null); break;
      case 'job/registered': this.backgroundJobRegistered(data, at, outputRun?.id ?? null); break;
      case 'job/settled': this.backgroundJobSettled(data, at, outputRun?.id ?? null); break;
      // The permission request of a tool call: the card shows that call as T3 shows a Claude request.
      case 'approval/asked': {
        const id = text(data.id);
        if (!id) return false;
        const tool = this.toolInputs.get(text(data.callId));
        const request = tool
          ? toolRequest(tool.name, tool.args, this.cwd)
          : toolRequest(text(data.toolName), {}, this.cwd);
        this.approvalDetails.set(id, { ...request, itemId: tool?.itemId });
        const item = this.item('item-approval-' + id);
        if (item) {
          item.requestKind = request.requestKind;
          if (this.executor === 'codex' && request.requestKind === 'command' && tool && text(tool.args.command)) item.prompt = text(tool.args.command);
        }
        const entry = this.requests.find(candidate => candidate.id === id);
        if (entry) entry.kind = request.requestKind;
        break;
      }
      case 'tool/result': this.toolResult(record(data.message), data.turn, at); break;
      default: return false;
    }
    this.touch(at);
    return true;
  }

  /** An item is returned only when an existing live row can be updated in place. */
  applyStreamFrame(frame: Record<string, any>, at = Date.now()): boolean | Item {
    const attempt = text(frame.attemptId);
    if (!attempt || this.retired.has(attempt)) return false;
    if (frame.type === 'start') {
      const key = String(frame.turn ?? '') + ':' + String(frame.step ?? '');
      if (this.live.has(attempt)) return false;
      this.live.set(attempt, { attemptId: attempt, key, turn: frame.turn, parts: {}, last: -1, gapped: false });
      return false;
    }
    const live = this.live.get(attempt);
    if (!live) return false;
    if (frame.type === 'gap') {
      if (live.gapped) return false;
      live.gapped = true;
      const current = this.currentRun();
      const turn = Number(live.turn);
      const matching = Number.isSafeInteger(turn) && turn > 0 ? this.runs[turn - 1] : undefined;
      const run = current && (current.status === 'running' || current.status === 'waiting') ? current : matching;
      const noticeId = 'item-stream-gap-' + attempt;
      this.streamGaps.set(attempt, noticeId);
      this.streamGapNotices.set(attempt, noticeId);
      if (!this.item(noticeId)) this.addItem({
        ...this.base(noticeId, 'system_notice', 'running', at, run?.id ?? null),
        message: 'Live updates were interrupted. Recovering the complete response from the journal…',
        level: 'info',
      });
      this.touch(at);
      return true;
    }
    if (frame.type === 'end') {
      this.retired.add(attempt);
      if (live.gapped) return true;
      let changed = false;
      for (const part of Object.values(live.parts)) {
        const item = this.item(part.itemId);
        if (item && !live.gapped) { item.streaming = false; item.updatedAt = iso(this.stoppedItemTime(item, at)); changed = true; }
      }
      return changed;
    }
    const chunk = record(frame.chunk);
    const kind = chunk.type === 'text-delta' ? 'text' : chunk.type === 'reasoning-delta' ? 'reasoning' : null;
    if (live.gapped || frame.type !== 'chunk' || !kind || typeof chunk.text !== 'string') return false;
    if (!Number.isSafeInteger(frame.index) || frame.index <= live.last) return false;
    live.last = frame.index;
    const part = live.parts[kind] ??= { itemId: 'item-live-' + attempt + '-' + kind, raw: '' };
    part.raw += chunk.text;
    const item = this.item(part.itemId);
    if (item) {
      Object.assign(item, { text: part.raw, updatedAt: iso(this.stoppedItemTime(item, at)) });
      if (item.streaming) return item;
      this.touch(at);
      return true;
    }
    const turn = String(live.turn ?? '');
    const current = this.currentRun();
    // An engine turn counter need not equal the number of user-visible runs.
    // A currently active run still owns its stream; a settled run must not
    // capture an early frame for the next one.
    const matching = turn ? this.runs[Number(turn) - 1] : undefined;
    const streamRun = this.isKimiJournal() ? this.kimiTurnRun(live.turn)
      : current && (current.status === 'running' || current.status === 'waiting') ? current
      : !turn ? current : matching && String(matching.ordinal) === turn ? matching : undefined;
    if (kind === 'text') this.addItem({ ...this.base(part.itemId, 'assistant_message', 'running', at, streamRun?.id ?? null), messageId: 'msg-live-' + attempt, text: part.raw, streaming: true });
    else this.addItem({ ...this.base(part.itemId, 'reasoning', 'running', at, streamRun?.id ?? null), text: part.raw, streaming: true });
    this.touch(at);
    return true;
  }

  setRunning(running: boolean, at = Date.now()): boolean {
    const engineChanged = this.engineRunning !== running;
    this.engineRunning = running;
    const run = this.currentRun();
    if (running && this.settledByGuess && run && (run.status === 'interrupted' || run.status === 'completed')) {
      // The history ended mid-turn because the turn is still going: it was not stopped.
      const notice = this.item('item-interrupted-' + run.id);
      if (notice) this.removeItem(notice);
      run.status = 'running'; run.completedAt = null; this.settledByGuess = false; this.running = true;
      return true;
    }
    // The engine says idle: no run stays open, whatever this flag held (the sidebar lists a thread with an open run as working).
    // Some harnesses report the process as idle while it is synchronously waiting for the person's
    // answer. The typed pending request is stronger evidence that the turn is still open; closing it
    // here would cancel the card before the native Broker's one-second read delay has elapsed.
    const open = !running && !!run && (run.status === 'running' || run.status === 'waiting')
      && this.outgoing.length === 0 && !this.requests.some(request => request.status === 'pending');
    if (this.running === running && !open) return engineChanged;
    this.running = running;
    if (open) { this.endTurn('completed', this.inferredEnd(run!, at)); this.settledByGuess = true; }
    return true;
  }

  /** «Стоп» went through: an open run ends as stopped. Returns whether anything changed. */
  interrupt(at: number): boolean {
    const run = this.stopRun();
    if (!run) return false;
    const endAt = this.stopTimes[String(run.ordinal)] !== undefined ? at : this.inferredEnd(run, at);
    this.endTurn('aborted', endAt, undefined, { kind: 'user' });
    this.settledByGuess = false;
    return true;
  }

  private stopRun() {
    const kimi = this.executor === 'kimi';
    const run = kimi ? this.kimiTurnRun(null) : this.currentRun();
    if (run && (run.status === 'running' || run.status === 'waiting' || (kimi && run.status === 'completed'))) return run;
    // A Kimi prompt can be accepted while its receipt is lost, before the journal
    // assigns it a native turn. Let Stop target that exact local run so the engine
    // can fence its admission without cancelling a later turn in the same session.
    if (kimi) {
      return this.runs.findLast(candidate => candidate.status === 'queued'
        && this.item('item-send-confirmation-' + candidate.userMessageId) !== undefined);
    }
    return undefined;
  }

  stopRunOrdinal() { return this.stopRun()?.ordinal; }
  isKimiPromptQueued(ordinal: number) { return this.runs[ordinal - 1]?.status === 'queued'; }

  /** Stable Kimi SDK message id for one still-queued local run; undefined after worker claim. */
  kimiQueuedNativeMessageId(runId: string): string | undefined {
    if (this.executor !== 'kimi') return undefined;
    const run = this.runsById.get(runId);
    if (!run || run.status !== 'queued') return undefined;
    for (const [nativeId, localId] of this.echoed) if (localId === run.userMessageId) return nativeId;
    return undefined;
  }

  discardLostKimiPrompts(): boolean {
    return this.discardKimiPrompts(new Set(this.runs.filter(run => run.status === 'queued').map(run => run.userMessageId)), true);
  }

  discardKimiPrompt(messageId: string) { return this.discardKimiPrompts(new Set([messageId])); }

  finishKimiRecovery() {
    this.forgetKimiReceipts(messageId => !this.runsById.has('run-' + messageId));
  }

  private forgetKimiReceipts(discarded: (messageId: string) => boolean) {
    for (let index = this.outgoing.length - 1; index >= 0; index--) {
      if (discarded(this.outgoing[index].messageId)) this.outgoing.splice(index, 1);
    }
    for (const [engineId, localId] of this.echoed) {
      if (discarded(localId)) this.echoed.delete(engineId);
    }
    if (!this.outgoing.length) this.kimiCancelledReceipts.clear();
  }

  private discardKimiPrompts(discarded: Set<string>, preserveReceipts = false): boolean {
    if (!discarded.size) return false;
    if (!preserveReceipts) this.forgetKimiReceipts(messageId => discarded.has(messageId));
    for (const messageId of discarded) {
      const run = this.runsById.get('run-' + messageId);
      const message = this.messagesById.get(messageId);
      if (!run || !message) continue;
      this.runs.splice(this.runs.indexOf(run), 1);
      this.runsById.delete(run.id);
      this.messages.splice(this.messages.indexOf(message), 1);
      this.messagesById.delete(messageId);
      this.userMessages--;
      for (const item of this.itemsByRun.get(run.id) ?? []) this.removeItem(item);
      this.itemsByRun.delete(run.id);
    }
    this.runs.forEach((run, index) => { run.ordinal = index + 1; });
    this.running = this.activeRunId() !== null || this.currentRun()?.status === 'queued';
    return true;
  }

  /** History ended without the closing event of its last turn and the engine is not working on it. */
  settleUnfinished(at = Date.now()) {
    if (this.engineRunning) return;
    const journalRun = this.executor === 'kimi' ? this.kimiTurnRun(null) : null;
    const run = journalRun ?? this.currentRun();
    if (run && (run.status === 'running' || run.status === 'waiting')) {
      this.endTurn('aborted', this.inferredEnd(run, at), undefined, undefined, undefined, journalRun ?? undefined);
      this.settledByGuess = true;
    }
  }

  /**
   * A permission request of the assistant (`approval.pending`), answered in the chat. Its visible text is
   * the engine's `humanText` for this approval id; the durable `approval/asked` only supplies the card kind.
   */
  approvalPending(params: { approvalId: string; humanText?: string; risk?: string }, at = Date.now(), deferAttribution = false) {
    if (!text(params.approvalId) || this.requests.some(request => request.id === params.approvalId)) return false;
    if (deferAttribution) this.deferredRequestIds.add(params.approvalId);
    const run = deferAttribution ? undefined : this.currentRun();
    // Access changes can ask for confirmation between turns, before the next
    // user message exists. Such a request does not belong to the previous run.
    const runId = run && (run.status === 'running' || run.status === 'waiting') ? run.id : null;
    const request = this.approvalDetails.get(params.approvalId) ?? { requestKind: 'command' };
    this.requests.push({ id: params.approvalId, kind: request.requestKind, status: 'pending', createdAt: at, resolvedAt: null });
    this.addItem({
      ...this.base('item-approval-' + params.approvalId, 'approval_request', 'waiting', at, runId),
      requestId: params.approvalId, requestKind: request.requestKind,
      ...((this.executor === 'codex' && request.requestKind === 'command' && request.itemId && request.prompt) ? { prompt: request.prompt } : text(params.humanText) ? { prompt: text(params.humanText) } : {}),
      // T3's own set for a Claude request without a standing grant (apps/server ClaudeAdapterV2.ts
      // `CLAUDE_NO_STANDING_GRANT_OPTIONS`): HoH allows one action at a time.
      options: [{ decision: 'decline', label: 'Decline' }, { decision: 'accept', label: 'Allow once' }],
    });
    if (run && run.status === 'running') run.status = 'waiting';
    this.touch(at);
    return true;
  }

  approvalResolved(params: { approvalId: string; outcome?: string }, at = Date.now()) {
    const request = this.requests.find(entry => entry.id === params.approvalId);
    if (!request || request.status !== 'pending') return false;
    const allowed = params.outcome === 'allowed-once';
    request.status = allowed || params.outcome === 'rejected' ? 'resolved' : 'cancelled';
    if (request.status === 'cancelled') this.deferredRequestIds.delete(params.approvalId);
    request.resolvedAt = at;
    if (request.status === 'resolved') request.decision = allowed ? 'accept' : 'decline';
    const item = this.item('item-approval-' + params.approvalId);
    if (item?.runId === null && !this.deferredRequestIds.has(params.approvalId)) this.removeItem(item);
    else if (item) this.settleItem(item, request.status === 'resolved' ? 'completed' : 'cancelled', at);
    this.approvalDetails.delete(params.approvalId);
    const run = this.currentRun();
    if (run && run.status === 'waiting' && !this.requests.some(entry => entry.status === 'pending')) run.status = 'running';
    this.touch(at);
    return true;
  }

  /** The engine asks either an ordinary question or for a credential in a T3 card. */
  questionAsked(question: EngineQuestion, at = Date.now(), deferAttribution = false) {
    if (this.requests.some(request => request.id === question.requestId)) return false;
    if (deferAttribution) this.deferredRequestIds.add(question.requestId);
    const [entry] = question.questions;
    const secret = question.questions.length === 1 && entry?.intent?.kind === 'secret-file';
    this.requests.push({ id: question.requestId, kind: secret ? 'secret' : 'user_input', status: 'pending', createdAt: at, resolvedAt: null });
    if (secret) this.addItem({
      ...this.base('item-question-' + question.requestId, 'secret_request', 'waiting', at, deferAttribution ? null : undefined),
      requestId: question.requestId,
      label: nonBlank(text(entry.header), 'Credential'),
      reason: nonBlank(text(entry.question), 'This request requires a credential to continue. The requester did not provide a reason.'),
      delivery: 'file',
      secretStatus: 'pending',
    });
    else this.addItem({
      ...this.base('item-question-' + question.requestId, 'user_input_request', 'waiting', at, deferAttribution ? null : undefined),
      requestId: question.requestId,
      questions: question.questions.map((entry, index) => {
        const approvalIntent = entry.intent?.kind === 'approval' ? entry.intent : undefined;
        const displayQuestion = localizedApprovalText(approvalIntent?.display?.question);
        const displayDetail = localizedApprovalText(approvalIntent?.display?.detail);
        const displayApprove = localizedApprovalText(approvalIntent?.display?.approve);
        const subject = text(approvalIntent?.subject?.name).trim();
        return {
          id: nonBlank(entry.id, 'q' + index),
          header: nonBlank([subject, text(entry.header).trim()].filter(Boolean).join(' · '), 'Question'),
          question: nonBlank([displayQuestion ?? entry.question, displayDetail, entry.detail].filter(Boolean).join('\n\n'), 'Question'),
          options: (entry.options ?? []).filter(option => text(option.label).trim()).map(option => ({
            label: option.label.trim() === approvalIntent?.approve ? displayApprove ?? option.label.trim() : option.label.trim(),
            description: nonBlank(text(option.description), option.label.trim()), value: option.label.trim(),
          })),
          multiSelect: entry.multiSelect === true,
          allowCustomAnswer: true,
        };
      }),
    });
    const run = deferAttribution ? undefined : this.currentRun();
    if (run && run.status === 'running') run.status = 'waiting';
    this.touch(at);
    return true;
  }

  questionClosed(requestId: string, answers: Record<string, unknown> | null, at = Date.now(), secretStatus?: 'saved' | 'declined') {
    const request = this.requests.find(entry => entry.id === requestId);
    // The engine can finish the turn before the private native invoke acknowledges its answer.
    if (!request || (request.status !== 'pending'
      && !(request.kind === 'secret' && request.status === 'cancelled' && secretStatus))) return false;
    const resolved = request.kind === 'secret' ? !!secretStatus : !!answers;
    if (!resolved) this.deferredRequestIds.delete(requestId);
    request.status = resolved ? 'resolved' : 'cancelled'; request.resolvedAt = at;
    if (request.kind !== 'secret' && answers) request.answers = answers;
    const item = this.item('item-question-' + requestId);
    if (item) {
      if (item.type === 'secret_request') item.secretStatus = secretStatus ?? 'cancelled';
      this.settleItem(item, resolved ? 'completed' : 'cancelled', at);
    }
    const run = this.currentRun();
    if (run && run.status === 'waiting' && !this.requests.some(entry => entry.status === 'pending')) run.status = 'running';
    this.touch(at);
    return true;
  }

  attributeDeferredRequest(id: string) {
    if (!this.deferredRequestIds.delete(id)) return false;
    const pending = this.pendingRequest(id);
    const runId = this.activeRunId();
    const item = this.item('item-approval-' + id) ?? this.item('item-question-' + id);
    if (!item) return false;
    if (runId === null) {
      if (!pending && item.type === 'approval_request') {
        this.removeItem(item);
        return true;
      }
      return false;
    }
    this.linkItemToRun(item, runId);
    const run = this.runsById.get(runId);
    if (pending && run?.status === 'running') run.status = 'waiting';
    return true;
  }

  cancelDeferredRequests(at: number) {
    let changed = false;
    for (const id of this.deferredRequestIds) {
      const request = this.pendingRequest(id);
      if (!request) continue;
      const closed = request.kind === 'user_input' || request.kind === 'secret'
        ? this.questionClosed(id, null, at)
        : this.approvalResolved({ approvalId: id }, at);
      if (closed) changed = true;
    }
    this.deferredRequestIds.clear();
    return changed;
  }

  pendingRequest(id: string) { return this.requests.find(request => request.id === id && request.status === 'pending'); }
  hasPendingApproval() {
    return this.requests.some(request => request.status === 'pending' && request.kind !== 'user_input' && request.kind !== 'secret');
  }
  activeRunId() {
    const run = this.executor === 'kimi' ? this.kimiTurnRun(null) : this.currentRun();
    return run && (run.status === 'running' || run.status === 'waiting') ? run.id : null;
  }
  latestRunCompletion() { return this.currentRun()?.completedAt ?? null; }
  latestUserActivity() { return this.messages.findLast(message => message.role === 'user')?.createdAt ?? this.createdAt; }
  userMessageCount() { return this.userMessages; }
  hasAcceptedPrompt() { return this.echoed.size > 0; }
  activeTitleTurn(): Readonly<Pick<JournalTurn, 'outcome'>> | null {
    return this.activeRunId() ? this.journalTurn : null;
  }
  titleContext(completionSeq?: number): ChatTitleMessage[] {
    const messages = this.messages.filter((message): message is Message & ChatTitleMessage => {
      if (message.streaming || message.interrupted) return false;
      const journal = this.messageJournal.get(message);
      const turn = journal?.turn;
      if (completionSeq !== undefined && (!journal || journal.seq > completionSeq
        || (turn && (!turn.outcome || turn.outcome.seq > completionSeq)))) return false;
      if (message.role === 'user') return journal !== undefined;
      if (message.role !== 'assistant') return false;
      if (turn) return !!turn.outcome && !['aborted', 'interrupted', 'error'].includes(turn.outcome.reason);
      const status = message.runId === null ? undefined : this.runsById.get(message.runId)?.status;
      return status !== 'interrupted' && status !== 'failed';
    });
    const journalSeq = (message: Message) => this.messageJournal.get(message)?.seq ?? Number.MAX_SAFE_INTEGER;
    const excerpts = messages.sort((left, right) => journalSeq(left) - journalSeq(right)).map((message): ChatTitleMessage => {
      const journal = this.messageJournal.get(message);
      const imageOnly = journal?.hasImage && (!journal.turn || journal.turn.outcome?.reason === 'completed') && !titleSource(message.text);
      return imageOnly ? { role: message.role, text: message.text, imageOnly: true } : message;
    });
    return selectTitleMessages(excerpts, completionSeq !== undefined);
  }
  editableUserMessage(id: string) {
    const source = this.editableMessages.get(id);
    const message = this.messagesById.get(id);
    return source && message?.role === 'user' ? { ...source, attachments: message.attachments ?? [] } : undefined;
  }
  setInteractionMode(mode: T3InteractionMode) { this.interactionMode = mode; }
  setRunningInteractionMode(mode: T3InteractionMode | null) { this.runningInteractionMode = mode; }
  private projectedInteractionMode(): T3InteractionMode {
    if (this.executor !== 'claude') return 'default';
    return (this.running || this.engineRunning || this.activeRunId() !== null) && this.runningInteractionMode !== null
      ? this.runningInteractionMode : this.interactionMode;
  }
  private projectedRuntimeMode() {
    if (!this.bindingKnown) return 'unknown';
    // A queued turn can start before the executor publishes its actual launch. Do not label
    // that interval with either the previous process or the newly selected access mode.
    if ((this.running || this.engineRunning || this.activeRunId() !== null) && this.runningInteractionMode === null) return 'unknown';
    return runtimeModeOf(this.mode);
  }

  private instanceId() { return !this.bindingKnown ? 'unknown' : EXECUTOR_INSTANCES[this.executor]; }
  private modelSelection() { return { instanceId: this.instanceId(), model: this.bindingKnown ? this.model : 'unknown', ...(this.options?.length ? { options: this.options } : {}) }; }
  titleText() { return nonBlank(this.title, 'New chat'); }

  lastCompletedAssistantReply(): string | null {
    const run = this.runs.at(-1);
    if (run?.status !== 'completed') return null;
    return this.messages.findLast(message =>
      message.role === 'assistant' && message.runId === run.id && !message.streaming,
    )?.text ?? null;
  }

  applyOrganization(patch: Partial<ThreadOrganization>) {
    this.organization = readThreadOrganization({ ...this.organization, ...patch });
  }

  private organizationProjection() {
    const state = this.organization;
    return {
      lastVisitedAt: nullableIso(state.lastVisitedAt),
      opens: state.opens,
      settledOverride: state.settledOverride,
      settledAt: nullableIso(state.settledAt),
      unsettledAt: nullableIso(state.unsettledAt),
      snoozedUntil: nullableIso(state.snoozedUntil),
      snoozedAt: nullableIso(state.snoozedAt),
      autoSettleDisabledAt: nullableIso(state.autoSettleDisabledAt),
      activeOrderKey: state.activeOrderKey,
      tags: state.tags,
    };
  }

  private titleRegenerationProjection() {
    return {
      titleRegeneration: this.titleRegeneration,
      ...(this.lastTitleRegeneration ? { lastTitleRegeneration: this.lastTitleRegeneration } : {}),
    };
  }

  /** A stable view of searchable timeline rows, including those outside the current page. */
  searchableTimeline(): SearchableTurnItem[] {
    const searchable: SearchableTurnItem[] = [];
    for (const item of this.rootItems) {
      if (item.type === 'proposed_plan') {
        searchable.push({ entryId: item.id, runId: item.runId, role: 'plan', text: text(item.markdown) });
      } else if (item.type === 'user_message' || item.type === 'assistant_message') {
        searchable.push({
          entryId: text(item.messageId) || item.id,
          runId: item.runId,
          role: item.type === 'user_message' ? 'user' : 'assistant',
          text: text(item.text),
          hasContext: item.context !== undefined,
          streaming: item.streaming === true,
        });
      }
    }
    return searchable;
  }

  *searchableMessages(): IterableIterator<SearchableMessage> {
    for (let index = this.messages.length - 1; index >= 0; index--) {
      const { id, role, text, createdAt, streaming } = this.messages[index];
      if (!streaming && (role === 'user' || role === 'assistant')) yield { id, role, text, createdAt };
    }
  }

  turnItemDetail(itemId: string, outputOffset?: number): Item | null {
    const item = this.item(itemId);
    if (!item) return null;
    if (this.changedSubagents.delete(item)) this.refreshSubagent(item);
    const fullOutput = this.fullToolOutputs.get(itemId);
    if (outputOffset !== undefined && fullOutput !== undefined) {
      const offset = Math.min(Math.max(0, Math.floor(outputOffset)), Math.max(0, fullOutput.length - 1));
      return { ...item, output: fullOutput.slice(offset, offset + TOOL_OUTPUT_PAGE_SIZE) };
    }
    return { ...item };
  }

  private wireTurnItem(item: Item): Item {
    if ((item.type === 'command_execution' || item.type === 'dynamic_tool' || item.type === 'file_search') && !isSubagentCall(item)
      && typeof item.output === 'string' && item.output.length > INLINE_TOOL_OUTPUT_LIMIT) {
      const { output: _output, results: _results, ...rest } = item;
      return { ...rest, outputOmitted: true };
    }
    return { ...item };
  }

  /** `OrchestrationV2ThreadProjection`, encoded. */
  *usageTurns() {
    if (!this.bindingKnown) return;
    for (const run of this.runs) {
      if (run.tokenUsage) yield { model: run.model ?? 'unknown', usage: run.tokenUsage, cacheCreationTokens: run.cacheCreationTokens ?? 0 };
    }
  }

  private lineage() {
    if (this.sideChat) {
      return {
        parentThreadId: this.sideChat.parentSessionId, relationshipToParent: 'fork',
        rootThreadId: this.sideChat.parentSessionId, sideChat: true,
      } as const;
    }
    return { parentThreadId: null, relationshipToParent: null, rootThreadId: this.id };
  }

  private subagentProjection() {
    const projectNative = (agent: NativeSubagent, harness: 'codex' | 'claude', sourceItemId?: string, nativeTask?: { taskId: string; toolUseId: string } | null) => ({
      ...agent, threadId: this.id, parentNodeId: NODE_ID, origin: 'provider_native' as const,
      createdBy: 'agent' as const, driver: harness === 'codex' ? 'codex' as const : 'claudeAgent' as const,
      providerInstanceId: EXECUTOR_INSTANCES[harness],
      providerThreadId: null, childThreadId: null,
      nativeTaskRef: nativeTask ? {
        driver: 'claudeAgent' as const, nativeId: nativeTask.taskId, strength: 'strong' as const,
        fingerprint: nativeTask.toolUseId,
      } : null,
      ...(sourceItemId ? { sourceItemId } : {}),
    });
    const codex = [...this.codexSubagents.values()].map(agent => projectNative(agent, 'codex'));
    if (this.executor !== 'claude') return codex;
    const claude = [...this.rootSubagents].map(item => {
      const input = record(item.input);
      const prompt = text(input.prompt).trim().slice(0, 4_096);
      const children = [...(this.childrenByParent.get(item.id) ?? [])];
      const task = this.claudeNativeTasks.get(item.id);
      const status = task || (!itemIsOpen(item.status) && children.some(child => itemIsOpen(child.status)))
        ? 'running' : item.status;
      const latestChild = children.at(-1);
      const updatedAt = latestChild && latestChild.updatedAt > item.updatedAt ? latestChild.updatedAt : item.updatedAt;
      return projectNative({
        id: CLAUDE_SUBAGENT_PREFIX + item.id,
        runId: item.runId,
        status,
        title: text(input.description).trim() || prompt.split('\n')[0].slice(0, 100) || text(input.subagent_type) || null,
        model: text(input.model) || null,
        prompt,
        result: this.subagentReport(item) || null,
        startedAt: item.startedAt,
        completedAt: itemIsOpen(status) ? null : updatedAt,
        updatedAt,
      }, 'claude', item.id, task);
    });
    return [...codex, ...claude];
  }

  private timelineItems() {
    for (const parent of this.changedSubagents) this.refreshSubagent(parent);
    this.changedSubagents.clear();
    const hidden = new Set<string>();
    if (this.executor === 'codex') {
      for (const request of this.requests) {
        if (request.status !== 'pending') continue;
        const detail = this.approvalDetails.get(request.id);
        if (detail?.requestKind === 'command' && detail.itemId) hidden.add(detail.itemId);
      }
    }
    return {
      items: hidden.size ? this.items.filter(item => !hidden.has(item.id)) : this.items,
      roots: hidden.size ? this.rootItems.filter(item => !hidden.has(item.id)) : this.rootItems,
    };
  }

  private timelineRow(item: Item, position: number) {
    return { position, visibility: 'local', sourceThreadId: this.id, sourceItemId: item.id, item: this.wireTurnItem(item) };
  }

  earlierTimeline(beforeOrdinal: number, limit: number) {
    const { roots } = this.timelineItems();
    const end = firstAtOrdinal(roots, beforeOrdinal);
    let start = Math.max(0, end - limit);
    // Ordinarily begin on a user message, keeping its answer and tool log with it.
    while (start > 0 && end - start < limit * 2 && roots[start].type !== 'user_message') start--;
    const items = roots.slice(start, end).map((item, index) => this.timelineRow(item, start + index));
    return { items, nextCursor: start > 0 ? String(roots[start].ordinal) : null, hasMoreHistory: start > 0 };
  }

  projection() { return this.timelineSnapshot().projection; }

  timelineSnapshot(limit = Infinity, retainedOrdinal?: number) {
    const { items, roots } = this.timelineItems();
    const start = retainedOrdinal === undefined ? Math.max(0, roots.length - limit) : firstAtOrdinal(roots, retainedOrdinal);
    const latestLocalTurnOrdinal = items.at(-1)?.ordinal ?? null;
    if (start === 0 || start === roots.length) {
      const rows = roots.map((item, position) => this.timelineRow(item, position));
      return {
        projection: this.project(items, rows, this.messages), historyCursor: null,
        hasMoreHistory: false, latestLocalTurnOrdinal,
      };
    }

    const boundary = roots[start].ordinal;
    // A running stream or unanswered decision keeps its row even outside the requested window.
    const pending = new Set(this.requests.filter(request => request.status === 'pending' && request.kind !== 'secret').map(request => request.id));
    const retained = [...this.openItems].filter(item => item.ordinal < boundary && (item.streaming === true || pending.has(item.requestId)))
      .sort((a, b) => a.ordinal - b.ordinal);
    const windowItems = retained.concat(items.slice(firstAtOrdinal(items, boundary)));
    const messageIds = new Set(windowItems.map(item => item.messageId));
    const rows = retained.filter(item => item.parentItemId === null).map(item => this.timelineRow(item, firstAtOrdinal(roots, item.ordinal)));
    for (let index = start; index < roots.length; index++) rows.push(this.timelineRow(roots[index], index));
    return {
      projection: this.project(windowItems, rows, this.messages.filter(message => messageIds.has(message.id))),
      historyCursor: String(boundary), hasMoreHistory: true, latestLocalTurnOrdinal,
    };
  }

  /** `OrchestrationV2ThreadProjection`, encoded with its visible rows already selected. */
  private project(items: readonly Item[], visibleTurnItems: ReturnType<ThreadModel['timelineRow']>[], messages: readonly Message[]) {
    const updatedAt = iso(this.updatedAt);
    return {
      thread: {
        createdBy: 'user', creationSource: 'web',
        id: this.id, projectId: this.projectId, title: this.titleText(), providerInstanceId: this.instanceId(),
        modelSelection: this.modelSelection(), runtimeMode: this.projectedRuntimeMode(), interactionMode: this.projectedInteractionMode(),
        branch: null, worktreePath: null, activeProviderThreadId: null,
        lineage: this.lineage(),
        forkedFrom: null, createdAt: iso(this.createdAt), updatedAt,
        pinnedAt: this.pinnedAt === null ? null : iso(this.pinnedAt), pinOrderKey: this.pinOrderKey,
        archivedAt: nullableIso(this.archivedAt), deletedAt: null,
        ...this.organizationProjection(),
        ...this.titleRegenerationProjection(),
        lastSnoozeWakeAt: nullableIso(this.organization.lastSnoozeWakeAt),
      },
      runs: this.runs.map(run => ({
        id: run.id, threadId: this.id, ordinal: run.ordinal, providerInstanceId: this.instanceId(),
        modelSelection: { instanceId: this.instanceId(), model: run.model ?? 'unknown' }, providerThreadId: null, userMessageId: run.userMessageId,
        rootNodeId: null, activeAttemptId: null, status: run.status, requestedAt: iso(run.requestedAt),
        startedAt: run.startedAt === null ? null : iso(run.startedAt), completedAt: run.completedAt === null ? null : iso(run.completedAt),
        checkpointId: null, contextHandoffId: null,
      })),
      attempts: [], nodes: [], subagents: this.subagentProjection(), providerSessions: [], providerThreads: [],
      providerTurns: this.runs.filter(run => run.tokenUsage).map(run => ({
        id: 'provider-turn-' + run.id, providerThreadId: 'hoh-' + this.id, nodeId: NODE_ID, runAttemptId: null,
        nativeTurnRef: null, ordinal: run.ordinal, status: run.status === 'waiting' ? 'running' : run.status, startedAt: run.startedAt === null ? null : iso(run.startedAt),
        completedAt: run.completedAt === null ? null : iso(run.completedAt), tokenUsage: { ...run.tokenUsage! }, model: run.model ?? 'unknown',
      })),
      runtimeRequests: this.requests.filter(request => request.kind !== 'secret').map(request => ({
        id: request.id, nodeId: NODE_ID, providerTurnId: null, nativeRequestRef: null, kind: request.kind, status: request.status,
        responseCapability: { type: 'live', providerSessionId: 'hoh-' + this.id },
        createdAt: iso(request.createdAt), resolvedAt: request.resolvedAt === null ? null : iso(request.resolvedAt),
        ...(request.decision ? { decision: request.decision } : {}), ...(request.answers ? { answers: request.answers } : {}),
      })),
      messages: messages.map(message => ({
        createdBy: message.role === 'user' ? 'user' : 'agent', creationSource: message.role === 'user' ? 'web' : 'provider',
        id: message.id, threadId: this.id, runId: message.runId, nodeId: null, role: message.role, text: message.text,
        ...attachmentProjection(message.attachments ?? []), streaming: message.streaming, createdAt: iso(message.createdAt), updatedAt: iso(message.updatedAt),
      })),
      plans: this.plans.map(plan => ({ ...plan })),
      turnItems: items.map(item => this.wireTurnItem(item)),
      checkpointScopes: [], checkpoints: [], contextHandoffs: [], contextTransfers: [],
      // Native subagent items stay in turnItems for state and attribution, while T3 displays their folded
      // transcript inside the expandable Agent/Task row instead of duplicating them in the root timeline.
      visibleTurnItems,
      updatedAt,
    };
  }

  /**
   * What the home screen shows of this chat (HOH-41 В2), from what the host already knows: the state of the last run,
   * its real steps (tool calls), and the request that waits for the person. Nothing is estimated.
   */
  home(turnOrdinal?: number): HomeEntry | null {
    const run = turnOrdinal === undefined ? this.currentRun() : this.runs.find(candidate => candidate.ordinal === turnOrdinal);
    if (!run) return null;
    const calls = [...(this.itemsByRun.get(run.id) ?? [])].filter(item => STEP_TYPES.has(item.type));
    const roots = calls.filter(item => item.parentItemId === null);
    const steps = roots.filter(item => !isSubagentCall(item));
    const agents: HomeAgent[] = roots.filter(isSubagentCall).map(item => {
      const input = record(item.input);
      const kind = text(input.subagent_type) || 'general-purpose';
      const child = [...(this.childrenByParent.get(item.id) ?? [])].at(-1);
      const childTool = child ? text(child.toolName) || child.type.replaceAll('_', ' ') : '';
      const currentStep = child?.type === 'assistant_message'
        ? text(child.text).replace(/\s+/g, ' ').trim()
        : child?.type === 'command_execution' ? text(child.input).replace(/\s+/g, ' ').trim()
        : child?.type === 'file_change' ? text(child.fileName)
        : child?.type === 'file_search' ? `Search: ${text(child.pattern)}`
        : child?.type === 'web_search' ? `Web: ${Array.isArray(child.patterns) ? child.patterns.join(', ') : ''}`
        : child ? (toolRequest(childTool, record(child.input), this.cwd).prompt ?? childTool).split('\n')[0] : '';
      const children = [...(this.childrenByParent.get(item.id) ?? [])];
      const activeChild = children.some(candidate => candidate.status === 'running' || candidate.status === 'waiting' || candidate.status === 'pending');
      const active = item.status === 'running' || item.status === 'waiting' || item.status === 'pending' || activeChild;
      // The Agent/Task result is authoritative: a subagent may recover from a failed inner command.
      const failed = item.status === 'failed';
      const completedTimes = [item, ...children].map(candidate => candidate.completedAt ? Date.parse(candidate.completedAt) : null).filter((value): value is number => value !== null);
      const state = active ? (item.status === 'waiting' ? 'waiting' : 'working')
        : failed ? 'failed' : item.status === 'interrupted' || item.status === 'cancelled' ? 'interrupted' : 'done';
      return {
        id: item.id, kind, name: text(input.description) || text(input.prompt).slice(0, 80) || kind,
        state,
        startedAt: Date.parse(item.startedAt), doneAt: active ? null : completedTimes.length ? Math.max(...completedTimes) : null,
        currentStep: currentStep ? currentStep.slice(0, 160) : null,
        result: this.subagentReport(item) || null,
      };
    });
    for (const agent of this.codexSubagents.values()) {
      if (agent.runId !== run.id) continue;
      const state = agent.status === 'pending' || agent.status === 'running' ? 'working'
        : agent.status === 'waiting' ? 'waiting'
        : agent.status === 'failed' ? 'failed'
        : agent.status === 'interrupted' || agent.status === 'cancelled' ? 'interrupted' : 'done';
      agents.push({
        id: agent.id, name: codexHomeAgentName(agent), kind: 'Codex', state,
        startedAt: Date.parse(agent.startedAt), doneAt: itemIsOpen(agent.status) ? null : Date.parse(agent.completedAt ?? agent.updatedAt),
        currentStep: itemIsOpen(agent.status) ? agent.result?.slice(0, 160) ?? null : null,
        result: agent.result,
      });
    }
    const pending = this.requests.find(request => request.status === 'pending');
    const waitingItem = pending && this.items.find(item => item.requestId === pending.id);
    const open = run.status === 'queued' || run.status === 'running' || run.status === 'waiting';
    const question = pending?.kind === 'secret' ? text(waitingItem?.label) : text(waitingItem?.questions?.[0]?.question);
    const interrupted = run.status === 'interrupted'
      && (run.interruptedOnShutdown || (run === this.currentRun() && this.settledByGuess));
    const stopped = this.isKimiJournal() && run.status === 'interrupted' && !!this.item('item-stop-' + run.id);
    return {
      id: this.id, title: this.titleText(), projectId: this.projectId, providerInstanceId: this.instanceId(),
      ...(this.pluginCreator ? { pluginCreator: true } : {}),
      // Requests are actionable state in their own right. A request can arrive with a
      // terminal run snapshot, so it must keep Home waiting until the request is resolved.
      state: pending && waitingItem ? 'waiting' : open ? (pending ? 'waiting' : 'working') : run.status === 'completed' ? 'done' : 'ended',
      turnOrdinal: run.ordinal,
      startedAt: run.startedAt ?? run.requestedAt, doneAt: run.completedAt,
      steps: { done: steps.filter(item => item.status !== 'running' && item.status !== 'waiting').length, total: steps.length }, agents,
      ...(interrupted ? { interrupted: true } : {}),
      ...(stopped ? { stopped: true } : {}),
      ...(run.status === 'failed' ? { failed: true } : {}),
      ...(pending && waitingItem ? {
        request: { id: pending.id, kind: pending.kind === 'user_input' || pending.kind === 'secret' ? 'question' : 'approval', requestKind: waitingItem.requestKind ?? null, text: question || text(waitingItem.prompt) },
        requestStartedAt: pending.createdAt,
      } : {}),
    };
  }

  /** `OrchestrationV2ThreadShell`, encoded: the row of the thread list. */
  shell() {
    const run = this.currentRun();
    const active = this.activeRunId();
    const pending = this.requests.find(request => request.status === 'pending');
    const visible = this.messages.findLast(message => message.text.trim());
    const lastUser = this.messages.findLast(message => message.role === 'user');
    return {
      createdBy: 'user', creationSource: 'web',
      id: this.id, projectId: this.projectId, title: this.titleText(), providerInstanceId: this.instanceId(),
      modelSelection: this.modelSelection(), runtimeMode: this.projectedRuntimeMode(), interactionMode: this.projectedInteractionMode(),
      branch: null, worktreePath: null,
      lineage: this.lineage(),
      forkedFrom: null, activeProviderThreadId: null,
      latestRunId: run?.id ?? null, activeRunId: active,
      latestRunCompletedAt: nullableIso(run?.completedAt ?? null),
      status: run ? (active ? (this.runsById.get(active)?.status === 'waiting' ? 'waiting' : 'running') : run.status) : 'idle',
      pendingRuntimeRequest: pending ? {
        id: pending.id, kind: pending.kind === 'secret' ? 'user_input' : pending.kind,
        ...(pending.kind === 'secret' ? { userOnly: true } : {}),
        createdAt: iso(pending.createdAt), blocking: true,
      } : null,
      latestVisibleMessage: visible ? { id: visible.id, role: visible.role, text: visible.text.slice(0, 400), updatedAt: iso(visible.updatedAt) } : null,
      // Null only for a chat made here that has no message yet (an empty draft): the window keeps it out of «Recent chats»
      // until the first message. A chat of the engine's history not read yet (older than today) is stamped by its last activity.
      latestUserMessageAt: lastUser ? iso(lastUser.createdAt) : this.loaded ? null : iso(this.updatedAt),
      hasActionableProposedPlan: this.plans.some(plan => plan.kind === 'proposed_plan' && plan.status === 'active'),
      goal: this.goal,
      itemCount: this.items.length, visibleItemCount: this.rootItems.length,
      createdAt: iso(this.createdAt), updatedAt: iso(this.updatedAt),
      pinnedAt: this.pinnedAt === null ? null : iso(this.pinnedAt), pinOrderKey: this.pinOrderKey,
      archivedAt: nullableIso(this.archivedAt), deletedAt: null,
      ...this.organizationProjection(),
      ...this.titleRegenerationProjection(),
    };
  }
}

/** HoH's chats folder as T3's own "No project" (apps/server ManagedProjectFolders.ts `ensureScratchProject`). */
export function hohProject(workspaceRoot: string, at: number) {
  return {
    id: HOH_PROJECT_ID,
    title: NO_PROJECT_TITLE,
    workspaceRoot,
    projectIcon: { kind: 'lucide', name: 'message-square-dashed', color: 'gray' },
    repositoryIdentity: null,
    defaultModelSelection: null,
    scripts: [],
    createdAt: iso(at),
    updatedAt: iso(at),
  };
}

/** A folder the person added as a T3 project ("Add project"), as the host keeps it. */
export interface FolderProject {
  readonly id: string;
  title: string;
  workspaceRoot: string;
  readonly createdAt: number;
  updatedAt: number;
  pinnedAt: number | null;
  archivedAt: number | null;
}

/** A folder project as T3's `OrchestrationProjectShell`, encoded (no git identity: HoH reads no repository). */
export function folderProject(project: FolderProject) {
  return {
    id: project.id,
    title: project.title,
    workspaceRoot: project.workspaceRoot,
    repositoryIdentity: null,
    defaultModelSelection: null,
    scripts: [],
    pinnedAt: project.pinnedAt === null ? null : iso(project.pinnedAt),
    archivedAt: project.archivedAt === null ? null : iso(project.archivedAt),
    createdAt: iso(project.createdAt),
    updatedAt: iso(project.updatedAt),
  };
}
