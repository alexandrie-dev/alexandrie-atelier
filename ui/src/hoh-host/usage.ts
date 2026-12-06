import type { ServerSettings, UsageCategoryCost, UsageModelPriceOverride } from '@t3tools/contracts';
import type { ThreadModel } from './threads.ts';
import { RpcFailure } from './wire.ts';

// Wire shape for server.getUsageSummary in the vendored T3 usage contract.
export interface UsageSummaryInput {
  sinceDay: string;
  untilDay: string;
  timeZone: string;
  resolution?: 'day' | 'hour';
  sinceTime?: string;
  untilTime?: string;
  modelFilter?: {
    include?: readonly { provider?: string; model: string }[];
    exclude?: readonly { provider?: string; model: string }[];
  };
}

interface UsageBucket {
  provider: 'claude' | 'codex';
  day: string;
  hourStart?: string;
  model: string;
  sourcePath: string;
  totals: {
    uncachedInputTokens: number;
    cachedInputTokens: number;
    cacheCreationTokens: number;
    outputTokens: number;
    reasoningTokens: number;
  };
  costUsd: number;
  cacheSavingsUsd: number;
  costSource: 'unpriced' | 'modelPriced';
  categoryCostUsd?: UsageCategoryCost;
  records: number;
  unpricedRecords: number;
  sessions: number;
}

export const usagePricing = { status: 'unavailable', source: 'HoH', fetchedAt: null, knownModels: 0 } as const;

function resolveAliases(aliases: Readonly<Record<string, string>>) {
  const resolved = new Map<string, string | undefined>();
  for (const model of Object.keys(aliases)) {
    if (resolved.has(model)) continue;
    const chain = new Set<string>();
    let target = model;
    while (Object.hasOwn(aliases, target) && !chain.has(target) && !resolved.has(target)) {
      chain.add(target);
      target = aliases[target]!;
    }
    // Keep original model IDs when a chain enters a cycle.
    const canonical = chain.has(target) ? undefined : resolved.has(target) ? resolved.get(target) : target;
    for (const alias of chain) resolved.set(alias, canonical);
  }
  return resolved;
}

function priceBucket(bucket: UsageBucket, price: UsageModelPriceOverride): UsageBucket {
  const { totals } = bucket;
  const input = price.inputCostPerMillionTokens / 1_000_000;
  const cacheRead = (price.cacheReadCostPerMillionTokens ?? price.inputCostPerMillionTokens) / 1_000_000;
  const cacheWrite = (price.cacheWriteCostPerMillionTokens ?? price.inputCostPerMillionTokens) / 1_000_000;
  const output = price.outputCostPerMillionTokens / 1_000_000;
  const categoryCostUsd = {
    input: totals.uncachedInputTokens * input,
    cacheRead: totals.cachedInputTokens * cacheRead,
    cacheWrite: totals.cacheCreationTokens * cacheWrite,
    output: totals.outputTokens * output,
  };
  const costUsd = categoryCostUsd.input + categoryCostUsd.cacheRead + categoryCostUsd.cacheWrite + categoryCostUsd.output;
  const cacheSavingsUsd = totals.cachedInputTokens * (input - cacheRead);
  // Keep the token report usable if one custom rate cannot be represented in the cost estimate.
  if (!Number.isFinite(costUsd) || !Number.isFinite(cacheSavingsUsd)) return bucket;
  return { ...bucket, categoryCostUsd, costUsd, cacheSavingsUsd, costSource: 'modelPriced', unpricedRecords: 0 };
}

export function usageSummary(
  input: UsageSummaryInput,
  threads: readonly ThreadModel[],
  inspected: ReadonlySet<string>,
  preferences?: Pick<ServerSettings, 'usagePriceOverrides' | 'usageModelAliases'>,
) {
  const started = Date.now();
  const hourMs = 60 * 60 * 1000;
  const { timeZone, sinceDay, untilDay, sinceTime, untilTime, modelFilter } = input;
  const since = sinceTime === undefined ? undefined : Date.parse(sinceTime);
  const until = untilTime === undefined ? undefined : Date.parse(untilTime);
  if (Number.isNaN(since) || Number.isNaN(until) ||
    (since !== undefined && until !== undefined && since >= until)) {
    throw new RpcFailure({
      _tag: 'UsageReadError', reason: 'invalidWindow',
      detail: 'Usage window timestamps must be valid and the end must be after the start.',
    });
  }
  const hourlyWindow = input.resolution === 'hour' && since !== undefined && until !== undefined;
  const date = new Intl.DateTimeFormat('sv-SE', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' });
  const localHour = input.resolution === 'hour' && !hourlyWindow ? new Intl.DateTimeFormat('en-GB', { timeZone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }) : undefined;
  const buckets: UsageBucket[] = [];
  const sources = [];
  const aliases = resolveAliases(preferences?.usageModelAliases ?? {});
  const prices = preferences?.usagePriceOverrides ?? {};
  for (const provider of ['claude', 'codex'] as const) {
    const sessions = threads.filter(thread => thread.executor === provider);
    const sourcePath = `hoh:chat-history:${provider}`;
    const byBucket = new Map<string, UsageBucket>();
    let distinctSessions = 0;
    for (const thread of sessions) {
      const sessionBuckets = new Set<string>();
      for (const { model: rawModel, usage, cacheCreationTokens } of thread.usageTurns()) {
        const sourceModel = rawModel.trim();
        const matches = (selector: { provider?: string; model: string }) =>
          (!selector.provider || selector.provider === provider) && selector.model === sourceModel;
        if ((modelFilter?.include && !modelFilter.include.some(matches)) || modelFilter?.exclude?.some(matches)) continue;
        const model = aliases.get(sourceModel) ?? sourceModel;
        const at = new Date(usage.updatedAt);
        const timestamp = at.getTime();
        if ((since !== undefined && timestamp < since) || (until !== undefined && timestamp >= until)) continue;
        const day = date.format(at);
        if (!hourlyWindow && (day < sinceDay || day > untilDay)) continue;
        let hourStart: string | undefined;
        if (hourlyWindow) {
          hourStart = new Date(since + Math.floor((timestamp - since) / hourMs) * hourMs).toISOString();
        } else if (localHour) {
          const minute = Number(localHour.formatToParts(at).find(part => part.type === 'minute')?.value ?? 0);
          at.setUTCSeconds(0, 0);
          at.setUTCMinutes(at.getUTCMinutes() - minute);
          hourStart = at.toISOString();
        }
        const key = JSON.stringify([day, hourStart, model]);
        let bucket = byBucket.get(key);
        if (!bucket) {
          bucket = {
            provider, day, ...(hourStart ? { hourStart } : {}), model, sourcePath,
            totals: { uncachedInputTokens: 0, cachedInputTokens: 0, cacheCreationTokens: 0, outputTokens: 0, reasoningTokens: 0 },
            costUsd: 0, cacheSavingsUsd: 0, costSource: 'unpriced', records: 0, unpricedRecords: 0, sessions: 0,
          };
        }
        const totals = {
          uncachedInputTokens: bucket.totals.uncachedInputTokens + Math.max(0, usage.inputTokens - usage.cachedInputTokens - cacheCreationTokens),
          cachedInputTokens: bucket.totals.cachedInputTokens + usage.cachedInputTokens,
          cacheCreationTokens: bucket.totals.cacheCreationTokens + cacheCreationTokens,
          outputTokens: bucket.totals.outputTokens + usage.outputTokens,
          reasoningTokens: bucket.totals.reasoningTokens + usage.reasoningOutputTokens,
        };
        byBucket.set(key, {
          ...bucket, totals, records: bucket.records + 1, unpricedRecords: bucket.unpricedRecords + 1,
          sessions: sessionBuckets.has(key) ? bucket.sessions : bucket.sessions + 1,
        });
        sessionBuckets.add(key);
      }
      if (sessionBuckets.size) distinctSessions++;
    }
    for (const bucket of byBucket.values()) {
      const price = Object.hasOwn(prices, bucket.model) ? prices[bucket.model] : undefined;
      buckets.push(price ? priceBucket(bucket, price) : bucket);
    }
    const scannedFiles = sessions.filter(thread => thread.loaded || inspected.has(thread.id)).length;
    const skippedFiles = sessions.length - scannedFiles;
    sources.push({
      fingerprint: { hostId: 'hoh-local', provider, resolvedHomePath: sourcePath, volumeId: '' },
      status: skippedFiles ? 'partial' : 'ok', scannedFiles, skippedFiles, malformedRecords: 0,
      distinctSessions, message: skippedFiles ? `Usage history is incomplete for ${skippedFiles} HoH chat(s).` : null,
    });
  }
  return {
    contractVersion: 6, readAt: new Date().toISOString(), timeZone, sinceDay, untilDay,
    buckets, sources, pricing: usagePricing,
    scanDurationMs: Date.now() - started, ...(modelFilter ? { modelFilter } : {}),
  };
}
