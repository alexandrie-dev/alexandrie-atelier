import type { ThreadStructure } from '@t3tools/client-runtime/state/models';
import * as DateTime from 'effect/DateTime';

export const SUBAGENT_PREVIEW_LIMIT = 4;

export function isActiveSubagent(status: string): boolean {
  return status === 'running' || status === 'pending' || status === 'waiting';
}

export function subagentPanelRows(items: ThreadStructure['turnItems']) {
  return items.flatMap(item => {
    if (item.type !== 'dynamic_tool' || item.parentItemId !== null || !/^(agent|task)$/i.test(item.toolName ?? '')) return [];
    return [{
      id: item.id,
      title: (item.title || 'Subagent').replace(/^Subagent:\s*/i, ''),
      status: item.status,
      startedAt: item.startedAt === null ? null : DateTime.formatIso(item.startedAt),
      completedAt: item.completedAt === null ? null : DateTime.formatIso(item.completedAt),
    }];
  });
}

export function subagentPanelWindow<Row extends { readonly status: string }>(rows: readonly Row[], expanded: boolean) {
  // Keep the original order within each state. Successful history never pushes current work out.
  const active = rows.filter(row => isActiveSubagent(row.status));
  const failed = rows.filter(row => row.status === 'failed');
  const settled = rows.filter(row => !isActiveSubagent(row.status) && row.status !== 'failed');
  return {
    visible: expanded ? [...active, ...failed, ...settled] : [...active, ...failed].slice(0, SUBAGENT_PREVIEW_LIMIT),
    active: active.length,
    failed: failed.length,
    done: rows.filter(row => row.status === 'completed').length,
    stopped: settled.filter(row => row.status !== 'completed' && row.status !== 'idle').length,
    idle: settled.filter(row => row.status === 'idle').length,
  };
}
