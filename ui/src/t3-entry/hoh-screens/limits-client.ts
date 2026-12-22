import type { UsageExecutor as Executor } from './usage.logic';
import { invoke } from '@tauri-apps/api/core';
import type { HohEngineLike } from '../host';
import type { ExecutorLimitsResult } from '../../protocol';

declare global { interface Window { __HOH_TRUST_ENGINE__?: HohEngineLike } }

const inFlight = new Map<Executor, Promise<ExecutorLimitsResult>>();

/** Share a pending request between the navigation summary and the Usage page. */
export function readLimits(executor: Executor): Promise<ExecutorLimitsResult> {
  const pending = inFlight.get(executor);
  if (pending) return pending;
  const request = (window.__HOH_TRUST_ENGINE__
    ? window.__HOH_TRUST_ENGINE__.request('hoh/executor/limits', { executor }) as Promise<ExecutorLimitsResult>
    : invoke<ExecutorLimitsResult>('engine_request', {
      method: 'hoh/executor/limits', params: { executor },
    })).catch((): ExecutorLimitsResult => ({ state: 'failed', windows: [] }))
    .finally(() => { inFlight.delete(executor); });
  inFlight.set(executor, request);
  return request;
}

/** A reset waits for the old read before requesting a fresh balance. */
export function pendingLimitRead(executor: Executor) { return inFlight.get(executor); }
