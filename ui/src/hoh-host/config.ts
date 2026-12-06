import { MAX_FILE_BYTES } from './composer.ts';
// The handshake answers of the HoH host, in the encoded (JSON) form of T3's contracts
// (packages/contracts/src/server.ts `ServerConfig`, `ServerProvider`; settings.ts `ServerSettings`).
// The capability flags tell the T3 client which features HoH supports. The chats' folder is T3's own "No project" (its scratch project,
// `scratchWorkspaceRoot`): T3 offers no git, branch or worktree there. What has no capability flag is
// limited by the server's managed policy, which T3 reads the same way (`managedPolicy`).

import { NEVER_CHECKED } from './provider-check-time.ts';
import { englishError } from './errors.ts';
import type { EditorId, ProviderInstanceId, ResolvedKeybindingsConfig, ServerConfigIssue } from '@t3tools/contracts';
import type { HohWindowPreferences } from '../t3-entry/local-settings.ts';

export const HOH_ENVIRONMENT_ID = 'hoh-local';
export const HOH_LABEL = 'Atelier';
export const KEYBINDINGS_LOCATION = 'HoH window preferences';
export const CLAUDE_INSTANCE_ID = 'claudeAgent';
export const CODEX_INSTANCE_ID = 'codex';
export const PI_INSTANCE_ID = 'pi';
export const KIMI_INSTANCE_ID = 'kimi';
export const EXECUTOR_INSTANCES = { claude: CLAUDE_INSTANCE_ID, codex: CODEX_INSTANCE_ID, pi: PI_INSTANCE_ID, kimi: KIMI_INSTANCE_ID } as const;
export const HOH_EXECUTORS = ['claude', 'codex', 'pi', 'kimi'] as const;
export const FULL_ACCESS_EXECUTORS = ['pi', 'kimi'] as const;
export type FullAccessExecutor = typeof FULL_ACCESS_EXECUTORS[number];
export const FULL_ACCESS_LABELS = { pi: 'Pi Agent', kimi: 'Kimi Code' } as const;

export function isFullAccessExecutor(executor: unknown): executor is FullAccessExecutor {
  return executor === 'pi' || executor === 'kimi';
}
/** T3's orchestration protocol (packages/contracts/src/environment.ts `ORCHESTRATION_PROTOCOL_VERSION`). */
export const ORCHESTRATION_PROTOCOL_VERSION = 2;

export interface EnvironmentPlatform {
  readonly os: 'darwin' | 'linux' | 'windows' | 'unknown';
  readonly arch: 'arm64' | 'x64' | 'other';
}

export function environmentDescriptor(platform: EnvironmentPlatform = { os: 'unknown', arch: 'other' }, localWorktrees = false, localGitWrite = false, freshContext = false, localPullRequestLinks = false, localProjectIcons = false) {
  return {
    environmentId: HOH_ENVIRONMENT_ID,
    label: HOH_LABEL,
    platform,
    serverVersion: '0.0.0-hoh',
    orchestrationProtocolVersion: ORCHESTRATION_PROTOCOL_VERSION,
    capabilities: {
      fileAttachments: { maxUploadBytes: MAX_FILE_BYTES },
      repositoryIdentity: false, connectionProbe: true, threadForceStop: true, inlineMessageContext: true,
      providerWorkspaceSnapshotsOnDemand: true, projectOrganization: true, sideChats: true,
      threadVisitedTracking: true, threadSettlement: true, threadSnooze: true,
      threadPinning: true, threadPinReorder: true, threadActiveReorder: true,
      usagePriceOverrides: true, usageModelAliases: true,
      ...(localPullRequestLinks ? { localPullRequestLinks: true } : {}),
      ...(localProjectIcons ? { localProjectIcons: true } : {}),
      ...(localWorktrees ? { localWorktrees: true } : {}),
      ...(localGitWrite ? { localGitWrite: true } : {}),
      commandOutputStreaming: true,
      ...(freshContext ? { freshContext: true } : {}),
    },
  };
}

export type T3RuntimeMode = 'approval-required' | 'auto-accept-edits' | 'auto' | 'full-access';
export type HohAccessMode = 'confirm' | 'auto-accept-edits' | 'auto' | 'full';
export type HohExecutor = typeof HOH_EXECUTORS[number];
export function isHohExecutor(value: unknown): value is HohExecutor {
  return HOH_EXECUTORS.some(executor => executor === value);
}
export type T3InteractionMode = 'default' | 'plan';

/**
 * T3's four modes and HoH's provider-neutral exact runtime mode, in order from narrowest to
 * widest. The engine translates auto-accept-edits to each executor's native spelling.
 */
const MODES: readonly (readonly [T3RuntimeMode, HohAccessMode])[] = [
  ['approval-required', 'confirm'], ['auto-accept-edits', 'auto-accept-edits'], ['auto', 'auto'], ['full-access', 'full'],
];
export const RUNTIME_MODES: readonly T3RuntimeMode[] = MODES.map(([runtime]) => runtime);

/** A mode nobody knows asks first. */
export function accessModeOf(mode: T3RuntimeMode): HohAccessMode {
  return MODES.find(([runtime]) => runtime === mode)?.[1] ?? 'confirm';
}
export function runtimeModeOf(mode: HohAccessMode): T3RuntimeMode {
  return MODES.find(([, access]) => access === mode)?.[0] ?? 'approval-required';
}
export function isAccessMode(value: unknown): value is HohAccessMode {
  return MODES.some(([, access]) => access === value);
}
/** How wide a mode is: confirm < auto-accept-edits < auto < full. */
export function accessRank(mode: HohAccessMode): number {
  return MODES.findIndex(([, access]) => access === mode);
}

/** `hoh/executor/discover` for Claude (ui/src/lib/executor.d.mts `DiscoverResult`). */
export interface HarnessDiscovery {
  readonly installed: boolean;
  readonly version: string | null;
  readonly versionStatus: 'supported' | 'unsupported' | 'unknown';
  readonly auth: 'authenticated' | 'unauthenticated' | 'unknown';
  readonly models: ReadonlyArray<{
    readonly id: string;
    readonly displayName?: string;
    readonly isDefault?: boolean;
    readonly effortLevels?: ReadonlyArray<{ readonly id: string; readonly description?: string }>;
    readonly defaultEffort?: string;
  }>;
  readonly supportedRuntimeModes?: ReadonlyArray<HohAccessMode>;
  readonly supportsPlanMode?: boolean;
  readonly supportsFreshContext?: boolean;
  readonly detail?: string | null;
  readonly warning?: string | null;
  readonly modelsComplete?: boolean;
  readonly failure?:
    | { readonly kind: 'timeout'; readonly operation: 'version' | 'initialize'; readonly timeoutSeconds: number }
    | { readonly kind: 'exit'; readonly operation: 'version' | 'initialize'; readonly exitCode: number | null }
    | null;
}
export type ClaudeDiscovery = HarnessDiscovery;
export type CodexDiscovery = HarnessDiscovery;

function providerRuntimeModes(discovery: HarnessDiscovery | null): readonly T3RuntimeMode[] {
  const supported = discovery?.supportedRuntimeModes;
  return supported === undefined ? RUNTIME_MODES : MODES.filter(([, access]) => supported.includes(access)).map(([runtime]) => runtime);
}

export const CODEX_PERMISSION_UNAVAILABLE = "Codex's managed policy blocks this permission mode. Choose an available mode in Permissions or contact your administrator.";

export function codexAccessMode(discovery: CodexDiscovery | null, requested: HohAccessMode): HohAccessMode {
  const modes = discovery?.supportedRuntimeModes;
  if (modes === undefined || modes.includes(requested)) return requested;
  if (modes.includes('confirm')) return 'confirm';
  throw new Error(CODEX_PERMISSION_UNAVAILABLE);
}

/** Claude Code's pointer at its own default model: not a model, and T3 does not list it. */
const CLAUDE_CODE_DEFAULT = 'default';

/**
 * T3's Claude catalog, in its order: slug, name and aliases of apps/server/src/provider/model-manifest.json
 * (`providers.claudeAgent.models`). T3 names Claude's models by it (ClaudeModelCatalog.ts
 * `resolveClaudeCatalogModel`, `claudeReportedModels`); a model it does not know keeps Claude's own name.
 */
const T3_CLAUDE_CATALOG: ReadonlyArray<readonly [string, string, ReadonlyArray<string>]> = [
  ['claude-opus-5-5', 'Claude Opus 5.5', ['opus', 'opus-5.5', 'claude-opus-5.5']],
  ['claude-sonnet-5-5', 'Claude Sonnet 5.5', ['sonnet', 'sonnet-5.5', 'claude-sonnet-5.5']],
  ['claude-fable-5-2', 'Claude Fable 5.2', ['fable', 'fable-5.2', 'claude-fable-5.2']],
  ['claude-fable-5-1', 'Claude Fable 5.1', ['fable-5.1', 'claude-fable-5.1']],
  ['claude-fable-5', 'Claude Fable 5', []],
  ['claude-opus-5', 'Claude Opus 5', ['opus-5', 'claude-opus-5.0', 'claude-opus-5-0']],
  ['claude-opus-4-8', 'Claude Opus 4.8', ['opus-4.8', 'claude-opus-4.8']],
  ['claude-opus-4-7', 'Claude Opus 4.7', ['opus-4.7', 'claude-opus-4.7']],
  ['claude-opus-4-6', 'Claude Opus 4.6', ['opus-4.6', 'claude-opus-4.6', 'claude-opus-4-6-20251117']],
  ['claude-opus-4-5', 'Claude Opus 4.5', []],
  ['claude-sonnet-5', 'Claude Sonnet 5', ['sonnet-5', 'claude-sonnet-5.0', 'claude-sonnet-5-0']],
  ['claude-sonnet-4-6', 'Claude Sonnet 4.6', ['sonnet-4.6', 'claude-sonnet-4.6', 'claude-sonnet-4-6-20251117']],
  ['claude-haiku-5-5', 'Claude Haiku 5.5', ['haiku', 'haiku-5.5', 'claude-haiku-5.5']],
  ['claude-haiku-4-5', 'Claude Haiku 4.5', ['haiku-4.5', 'claude-haiku-4.5', 'claude-haiku-4-5-20251001']],
];
/**
 * Reasoning levels per catalog model (model-manifest.json `profiles.<profile>.capabilities` "effort", `adapter.claudeCode.effortMap`):
 * the same levels and default as T3. "ultracode", "ultrathink" (T3's own multi-agent and prompt tricks) and "Fast Mode" are
 * left out: the engine runs Claude Code only. `def` is the default level, `drop` a level the model lacks, `map` T3's remap.
 */
const EFFORT_LABELS: Readonly<Record<string, string>> = { low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra High', max: 'Max' };
const EFFORT_BY_SLUG: Readonly<Record<string, { def: string; drop?: string; map?: Record<string, string> } | null>> = {
  'claude-opus-5-5': { def: 'medium' }, 'claude-sonnet-5-5': { def: 'high' }, 'claude-fable-5-2': { def: 'medium' }, 'claude-fable-5-1': { def: 'medium' },
  'claude-fable-5': { def: 'medium' }, 'claude-opus-5': { def: 'high' }, 'claude-opus-4-8': { def: 'high' }, 'claude-opus-4-7': { def: 'xhigh', map: { xhigh: 'max' } },
  'claude-opus-4-6': { def: 'high', drop: 'xhigh' }, 'claude-opus-4-5': { def: 'high', drop: 'xhigh' }, 'claude-sonnet-5': { def: 'high' },
  'claude-sonnet-4-6': { def: 'high', drop: 'xhigh', map: { max: 'high' } }, 'claude-haiku-5-5': { def: 'medium' }, 'claude-haiku-4-5': null,
};

/** T3's model for a new Claude chat (model-manifest.json `providers.claudeAgent.defaults.chat`). */
const T3_DEFAULT_CLAUDE = 'claude-opus-5-5';

/** The catalog entry of a model id as Claude reports it: by slug or alias, without a `[1m]` or date suffix. */
function catalogIndex(id: string): number {
  const bare = id.trim().toLowerCase().replace(/\[[^\]]*\]$/, '').trim();
  const ids = [bare, bare.replace(/-\d{8}$/, '')];
  return T3_CLAUDE_CATALOG.findIndex(([slug, , aliases]) => ids.some(value => value === slug || aliases.includes(value)));
}

/**
 * The engine's Claude models as T3 lists Claude's: catalog names in catalog order, then models the catalog
 * does not know under Claude's own name; `default` and second ids of one catalog model are left out.
 * The slug stays the engine's id: it is what the engine selects.
 */
export function claudeModels(discovery: ClaudeDiscovery | null) {
  const reported = (discovery?.models ?? []).filter(model => typeof model.id === 'string' && model.id.trim() && model.id.trim() !== CLAUDE_CODE_DEFAULT);
  const known = new Map<number, { slug: string; name: string; effort?: string }>();
  const other: { slug: string; name: string; effort?: string }[] = [];
  // A plain id wins over its `[1m]` variant.
  for (const model of [...reported].sort((a, b) => Number(a.id.includes('[')) - Number(b.id.includes('[')))) {
    const index = catalogIndex(model.id);
    if (index < 0) other.push({ slug: model.id, name: (model.displayName ?? '').trim() || model.id });
    else if (!known.has(index)) known.set(index, { slug: model.id, name: T3_CLAUDE_CATALOG[index][1], effort: T3_CLAUDE_CATALOG[index][0] });
  }
  const list = [...[...known.entries()].sort(([a], [b]) => a - b).map(([, model]) => model), ...other];
  // Nothing to choose from (the engine could not ask Claude): Claude Code picks.
  if (!list.length) list.push({ slug: CLAUDE_CODE_DEFAULT, name: 'Claude' });
  return list.map(({ effort, ...model }) => {
    const levels = effort ? EFFORT_BY_SLUG[effort] : null;
    const options = levels ? Object.keys(EFFORT_LABELS).filter(id => id !== levels.drop).map(id => ({ id, label: EFFORT_LABELS[id], ...(id === levels.def ? { isDefault: true } : {}) })) : [];
    return { ...model, isCustom: false, capabilities: options.length ? { optionDescriptors: [{ id: 'effort', label: 'Reasoning', type: 'select', options }] } : null };
  });
}

/** The level for the engine: the person's choice in T3's model menu, as T3 maps it for that model (`effortMap`); null when none or unknown. */
export function effortOf(model: string | undefined, selection: unknown): string | null {
  const chosen = Array.isArray(selection) ? selection.find((entry: any) => entry?.id === 'effort')?.value : undefined;
  if (typeof chosen !== 'string' || !(chosen in EFFORT_LABELS)) return null;
  const index = model ? catalogIndex(model) : -1;
  const levels = index < 0 ? null : EFFORT_BY_SLUG[T3_CLAUDE_CATALOG[index][0]];
  if (!levels || levels.drop === chosen) return null;
  return levels.map?.[chosen] ?? chosen;
}

/** T3's model for a new chat when the engine offers it, else the first one. */
export function defaultClaudeModel(discovery: ClaudeDiscovery | null): string {
  const models = claudeModels(discovery);
  return (models.find(model => T3_CLAUDE_CATALOG[catalogIndex(model.slug)]?.[0] === T3_DEFAULT_CLAUDE) ?? models[0]).slug;
}

/** The id when T3 lists it; Claude Code's `default` and ids the engine no longer offers are not. */
export function listedClaudeModel(discovery: ClaudeDiscovery | null, id: unknown): string | null {
  return typeof id === 'string' && claudeModels(discovery).some(model => model.slug === id) ? id : null;
}

/** T3's own words for Claude's state (apps/server/src/provider/ClaudeProvider.ts); the engine's are not English. */
function probeFailureMessage(failure: ClaudeDiscovery['failure']): string | undefined {
  if (!failure) return undefined;
  const operation = failure.operation === 'version' ? 'running `claude --version`' : 'waiting for `initialize`';
  if (failure.kind === 'timeout') {
    const seconds = Math.max(0, Math.round(failure.timeoutSeconds));
    return `Claude Agent CLI health check timed out after ${seconds} ${seconds === 1 ? 'second' : 'seconds'} while ${operation}.`;
  }
  const ended = failure.exitCode === null ? 'was terminated by a signal' : `exited with code ${failure.exitCode}`;
  return `Claude Agent CLI health check failed: ${failure.operation === 'version' ? '`claude --version`' : '`initialize`'} ${ended}.`;
}

function claudeMessage(discovery: ClaudeDiscovery | null, requestFailure?: unknown): string | undefined {
  if (requestFailure !== undefined) return englishError(requestFailure, 'Failed to execute Claude Agent CLI health check.');
  if (discovery === null) return 'Checking Claude Code sign-in…';
  if (!discovery.installed) return 'Claude Agent CLI (`claude`) was not found on PATH.';
  if (discovery.auth === 'unauthenticated') return 'Claude Code is not authenticated. Run `claude auth login` and try again.';
  const failure = probeFailureMessage(discovery.failure);
  if (failure) return failure;
  if (discovery.warning && !discovery.detail) return discovery.warning;
  if (discovery.auth !== 'authenticated') {
    const detail = discovery.detail?.trim();
    return detail
      ? englishError(detail, 'Claude Code sign-in could not be verified. Check the account state and retry the health check.')
      : 'Claude Code sign-in could not be verified. Retry the health check to confirm access.';
  }
  const detail = discovery.detail?.trim();
  return detail ? englishError(detail, 'Claude Agent CLI is installed but failed to run.') : undefined;
}

const CODEX_EFFORT_LABELS: Readonly<Record<string, string>> = {
  off: 'Off', on: 'On', none: 'None', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra High', max: 'Max', ultra: 'Ultra',
};

/** Codex's catalog is not copied into HoH: app-server's ordered `model/list` is the catalog. */
function nativeModels(discovery: HarnessDiscovery | null, label: string) {
  const models = (discovery?.models ?? []).filter(model => typeof model.id === 'string' && model.id.trim());
  if (!models.length) return [{ slug: 'default', name: label, isCustom: false, capabilities: null }];
  return models.map(model => {
    const options = (model.effortLevels ?? []).map(effort => ({
      id: effort.id,
      label: CODEX_EFFORT_LABELS[effort.id] ?? effort.id,
      ...(effort.description ? { description: effort.description } : {}),
      ...(effort.id === model.defaultEffort ? { isDefault: true } : {}),
    }));
    return {
      slug: model.id,
      name: model.displayName?.trim() || model.id,
      isCustom: false,
      ...(model.isDefault ? { isDefault: true } : {}),
      capabilities: options.length ? { optionDescriptors: [{ id: 'reasoningEffort', label: 'Reasoning', type: 'select', options, ...(model.defaultEffort ? { currentValue: model.defaultEffort } : {}) }] } : null,
    };
  });
}

export function codexModels(discovery: CodexDiscovery | null) {
  return nativeModels(discovery, 'Codex');
}

function fullAccessModels(executor: FullAccessExecutor, discovery: HarnessDiscovery | null) {
  return nativeModels(discovery, FULL_ACCESS_LABELS[executor]);
}

export function fullAccessModel(executor: FullAccessExecutor, discovery: HarnessDiscovery | null, preferred?: unknown): string {
  const models = fullAccessModels(executor, discovery);
  if (executor === 'kimi' && models.some(model => model.slug === 'default' && model.isDefault)) return 'default';
  return (models.find(model => model.slug === preferred) ?? models.find(model => model.isDefault) ?? models[0]).slug;
}

export function defaultCodexModel(discovery: CodexDiscovery | null): string {
  const models = codexModels(discovery);
  return (models.find(model => model.isDefault) ?? models[0]).slug;
}

export function listedCodexModel(discovery: CodexDiscovery | null, id: unknown): string | null {
  return typeof id === 'string' && codexModels(discovery).some(model => model.slug === id) ? id : null;
}

/** T3 calls Codex's option `reasoningEffort`; the engine forwards its native value unchanged. */
export function codexEffortOf(selection: unknown): string | null {
  const chosen = Array.isArray(selection) ? selection.find((entry: any) => entry?.id === 'reasoningEffort')?.value : undefined;
  return typeof chosen === 'string' && chosen.trim() ? chosen : null;
}

/** Only Fast is supported by Atelier's Codex turn/start adapter. */
export function codexServiceTierOf(selection: unknown): 'fast' | null {
  const chosen = Array.isArray(selection) ? selection.find((entry: any) => entry?.id === 'serviceTier')?.value : undefined;
  return chosen === 'fast' ? 'fast' : null;
}

function codexMessage(discovery: CodexDiscovery | null, requestFailure?: unknown): string | undefined {
  if (requestFailure !== undefined) return englishError(requestFailure, 'Failed to execute Codex CLI health check.');
  if (discovery === null) return 'Checking Codex CLI…';
  const detail = discovery.detail?.trim();
  if (!discovery.installed) return englishError(detail, 'Codex CLI (`codex`) was not found on PATH.');
  if (discovery.auth === 'unauthenticated') return 'Codex CLI is not authenticated. Run `codex login` and try again.';
  return detail ? englishError(detail, 'Codex CLI is installed but failed to run.') : undefined;
}

export function codexProvider(discovery: CodexDiscovery | null, now: string, requestFailure?: unknown) {
  const supportedRuntimeModes = providerRuntimeModes(discovery);
  const message = codexMessage(discovery, requestFailure) ?? (supportedRuntimeModes.length === 0 ? CODEX_PERMISSION_UNAVAILABLE : discovery?.warning ?? undefined);
  const pending = discovery === null && requestFailure === undefined;
  const ready = requestFailure === undefined && discovery?.installed === true
    && discovery.versionStatus !== 'unsupported' && discovery.auth !== 'unauthenticated'
    && !discovery.detail && !discovery.failure && supportedRuntimeModes.length > 0 && discovery.models.length > 0;
  return {
    instanceId: CODEX_INSTANCE_ID,
    driver: CODEX_INSTANCE_ID,
    displayName: 'Codex',
    showInteractionModeToggle: ready && discovery?.supportsPlanMode === true,
    supportsFreshContext: ready && discovery?.supportsFreshContext === true,
    supportedRuntimeModes,
    supportsConversationRollback: false,
    supportsTextGeneration: false,
    enabled: true,
    installed: discovery?.installed ?? false,
    version: discovery?.version?.trim() || null,
    status: ready ? 'ready' : pending ? 'warning' : 'error',
    availability: ready ? 'available' : 'unavailable',
    ...(requestFailure === undefined ? {} : { unavailableReason: message }),
    auth: { status: (requestFailure === undefined ? discovery?.auth : undefined) ?? 'unknown' },
    checkedAt: now,
    ...(message === undefined ? {} : { message }),
    models: codexModels(discovery),
    slashCommands: [{
      name: 'goal',
      description: 'View or manage this chat goal, separate from its first request',
      input: { hint: 'view | <objective> | edit <objective> | pause [reason] | resume | clear' },
    }, {
      name: 'feedback',
      description: 'Send feedback and chat logs to OpenAI',
      input: { hint: '[reason]' },
    }],
    skills: [],
  };
}

export function fullAccessProvider(executor: FullAccessExecutor, discovery: HarnessDiscovery | null, now: string, accessKnown = true, requestFailure?: unknown) {
  const pending = discovery === null && requestFailure === undefined;
  const label = FULL_ACCESS_LABELS[executor];
  const ready = requestFailure === undefined && discovery?.installed === true && discovery.versionStatus === 'supported'
    && (executor === 'kimi' ? discovery.auth === 'authenticated' : discovery.models.length > 0)
    && !discovery.detail;
  const message = requestFailure !== undefined ? englishError(requestFailure, `Could not check ${label}. Retry the provider check.`)
    : discovery?.detail ?? discovery?.warning ?? (pending ? `Checking ${label}…` : undefined);
  return {
    instanceId: executor,
    driver: executor,
    displayName: label,
    showInteractionModeToggle: false,
    supportedRuntimeModes: accessKnown ? ['full-access'] : [],
    supportsConversationRollback: false,
    supportsTextGeneration: false,
    enabled: true,
    installed: discovery?.installed ?? false,
    version: discovery?.version ?? null,
    status: ready ? 'ready' : pending ? 'warning' : 'error',
    availability: ready ? 'available' : 'unavailable',
    ...(requestFailure === undefined ? {} : { unavailableReason: message }),
    auth: { status: (requestFailure === undefined ? discovery?.auth : undefined) ?? 'unknown' },
    checkedAt: now,
    ...(message ? { message } : {}),
    models: fullAccessModels(executor, discovery),
    slashCommands: [],
    skills: [],
  };
}

/** What T3's welcome page and provider settings show: found or not, signed in or not, as the engine says. */
export function claudeProvider(discovery: ClaudeDiscovery | null, now: string, accessKnown = true, requestFailure?: unknown) {
  const pendingHealth = discovery === null && requestFailure === undefined;
  const checked = requestFailure === undefined && discovery?.installed === true
    && discovery.versionStatus !== 'unsupported' && !discovery.detail && !discovery.failure;
  const ready = checked && discovery.auth === 'authenticated';
  const cloud = checked && discovery.auth === 'unknown' && !!discovery.warning;
  const message = claudeMessage(discovery, requestFailure);
  return {
    instanceId: CLAUDE_INSTANCE_ID,
    driver: CLAUDE_INSTANCE_ID,
    displayName: 'Claude',
    showInteractionModeToggle: true,
    supportedRuntimeModes: accessKnown ? providerRuntimeModes(discovery) : [],
    supportsConversationRollback: false,
    supportsTextGeneration: false,
    reportsContextWindow: true,
    supportsFreshContext: (ready || cloud) && discovery?.supportsFreshContext === true,
    enabled: true,
    installed: discovery?.installed ?? false,
    version: discovery?.version?.trim() || null,
    status: ready ? 'ready' : pendingHealth || cloud ? 'warning' : 'error',
    availability: ready || cloud ? 'available' : 'unavailable',
    ...(requestFailure === undefined ? {} : { unavailableReason: message }),
    auth: { status: (requestFailure === undefined ? discovery?.auth : undefined) ?? 'unknown', ...(cloud ? { type: 'cloud' } : {}) },
    checkedAt: now,
    ...(message ? { message } : {}),
    models: claudeModels(discovery),
    slashCommands: [],
    skills: [],
  };
}

/** Every `ServerSettings` field has a decoding default; only what HoH decides is sent. */
export function serverSettings(
  model: string,
  defaultMode: HohAccessMode,
  overrides: Record<string, unknown> = {},
  instanceId = CLAUDE_INSTANCE_ID,
  accessKnown = true,
  windowPreferences?: HohWindowPreferences,
) {
  const settings = {
    ...overrides,
    ...windowPreferences,
    // "Add project" offers no repository host to clone from (T3 turns its default host off by this setting:
    // client-runtime/src/operations/projects.ts `isSourceControlProviderOffered`). HoH adds local folders.
    offeredSourceControlProviders: { github: false },
    defaultModelSelection: { instanceId, model },
    // HoH manages these instances. T3 leaves unconfigured external instances disabled.
    providerInstances: {
      ...windowPreferences?.providerInstances,
      ...Object.fromEntries(FULL_ACCESS_EXECUTORS.map(driver => [driver, {
        ...windowPreferences?.providerInstances[driver as ProviderInstanceId],
        driver, enabled: true, config: { enabled: true },
      }])),
    },
    // The native T3 context-window component lives in Thread details and is opt-in by default.
    // HoH reports Claude usage, so keep that row visible without requiring a hidden Labs setting.
    threadDetailsItems: { context: true },
    // The mode a new thread starts in (T3's setting), not the mode in effect: T3 shows the mode chip under
    // the composer only while a thread's mode differs from it (chat/composerControlsOwnership.ts).
    defaultRuntimeMode: runtimeModeOf(defaultMode),
  };
  if (accessKnown) return settings;
  const { defaultRuntimeMode: _unknown, ...withoutMode } = settings;
  return withoutMode;
}

export interface ConfigInput {
  readonly cwd: string;
  readonly localWorktrees?: boolean;
  readonly localGitWrite?: boolean;
  readonly localPullRequestLinks?: boolean;
  readonly localProjectIcons?: boolean;
  readonly newProjectsRoot?: string;
  readonly platform?: EnvironmentPlatform;
  readonly availableEditors?: readonly EditorId[];
  readonly claudeDiscovery: ClaudeDiscovery | null;
  readonly codexDiscovery: CodexDiscovery | null;
  readonly fullAccessDiscovery?: Readonly<Record<FullAccessExecutor, HarnessDiscovery | null>>;
  readonly discoveryFailures?: Partial<Record<HohExecutor, unknown>>;
  readonly checkedAt?: Partial<Record<HohExecutor, string>>;
  readonly defaultMode: HohAccessMode;
  readonly defaultInstanceId?: string;
  readonly defaultModel?: string;
  readonly accessKnown?: boolean;
  readonly settingsOverrides?: Record<string, unknown>;
  readonly windowPreferences?: HohWindowPreferences;
  readonly keybindings?: ResolvedKeybindingsConfig;
  readonly keybindingsConfigPath?: string | null;
  readonly issues?: readonly ServerConfigIssue[];
  readonly sessionDiagnostics?: readonly {
    readonly id?: string;
    readonly state: string;
    readonly recoveryCandidates?: readonly { readonly copyNumber: number; readonly version: string; readonly createdAt: number; readonly formatVersion: number; readonly sizeBytes: number }[];
  }[];
  readonly sessionListFailure?: string;
  readonly now: string;
}

/**
 * The managed policy limits the welcome page and add-provider dialog to HoH's registered agents,
 * and disables the ACP registry and T3 Connect
 * (phone, guest links); no usage data is collected, which the welcome page says instead of T3's notice.
 */
export const HOH_MANAGED_POLICY = {
  organization: HOH_LABEL,
  lockedSettings: [],
  limits: {
    connect: false,
    telemetry: false,
    providers: { allowedDrivers: Object.values(EXECUTOR_INSTANCES) },
  },
};

export function presentProvider<T extends { readonly instanceId: string }>(provider: T, preferences?: HohWindowPreferences): T {
  const appearance = preferences?.providerInstances[provider.instanceId as ProviderInstanceId];
  return {
    ...provider,
    ...(appearance?.displayName ? { displayName: appearance.displayName } : {}),
    ...(appearance?.accentColor ? { accentColor: appearance.accentColor } : {}),
  };
}

export function serverConfig(input: ConfigInput) {
  const checkedAt = (executor: HohExecutor) => input.checkedAt?.[executor] ?? NEVER_CHECKED;
  const instanceId = Object.values(EXECUTOR_INSTANCES).find(id => id === input.defaultInstanceId) ?? CLAUDE_INSTANCE_ID;
  const model = input.defaultModel ?? ({
    [CLAUDE_INSTANCE_ID]: () => defaultClaudeModel(input.claudeDiscovery),
    [CODEX_INSTANCE_ID]: () => defaultCodexModel(input.codexDiscovery),
    [PI_INSTANCE_ID]: () => fullAccessModel('pi', input.fullAccessDiscovery?.pi ?? null),
    [KIMI_INSTANCE_ID]: () => fullAccessModel('kimi', input.fullAccessDiscovery?.kimi ?? null),
  })[instanceId]();
  return {
    environment: environmentDescriptor(input.platform, input.localWorktrees, input.localGitWrite,
      input.claudeDiscovery?.supportsFreshContext === true || input.codexDiscovery?.supportsFreshContext === true,
      input.localPullRequestLinks, input.localProjectIcons),
    auth: {
      policy: 'desktop-managed-local',
      bootstrapMethods: ['desktop-bootstrap'],
      sessionMethods: ['browser-session-cookie'],
      sessionCookieName: 'hoh_session',
    },
    cwd: input.cwd,
    // The folder HoH runs chats in is T3's "No project" (apps/server ManagedProjectFolders): no git there.
    scratchWorkspaceRoot: input.cwd,
    ...(input.newProjectsRoot ? { newProjectsRoot: input.newProjectsRoot } : {}),
    threadSnapshotPagination: true,
    threadFind: true,
    threadFindProgressive: true,
    sessionDiagnostics: input.sessionDiagnostics ?? [],
    ...(input.sessionListFailure ? { sessionListFailure: input.sessionListFailure } : {}),
    managedPolicy: HOH_MANAGED_POLICY,
    keybindingsConfigPath: input.keybindingsConfigPath ?? KEYBINDINGS_LOCATION,
    keybindings: input.keybindings ?? [],
    issues: input.issues ?? [],
    providers: [
      claudeProvider(input.claudeDiscovery, checkedAt('claude'), input.accessKnown !== false, input.discoveryFailures?.claude),
      codexProvider(input.codexDiscovery, checkedAt('codex'), input.discoveryFailures?.codex),
      ...FULL_ACCESS_EXECUTORS.map(executor =>
        fullAccessProvider(executor, input.fullAccessDiscovery?.[executor] ?? null, checkedAt(executor), input.accessKnown !== false, input.discoveryFailures?.[executor])),
    ].map(provider => presentProvider(provider, input.windowPreferences)),
    availableEditors: input.availableEditors ?? [],
    observability: {
      logsDirectoryPath: '/hoh/logs',
      localTracingEnabled: false,
      otlpTracesEnabled: false,
      otlpMetricsEnabled: false,
      otlpLogsEnabled: false,
    },
    settings: serverSettings(model, input.defaultMode, input.settingsOverrides, instanceId, input.accessKnown !== false, input.windowPreferences),
    serverTime: input.now,
  };
}
