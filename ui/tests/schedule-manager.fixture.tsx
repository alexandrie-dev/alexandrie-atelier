import React from 'react';
import { createRoot } from 'react-dom/client';
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider, useRouterState } from '@tanstack/react-router';
import { ScheduleManager } from '../src/t3-entry/ScheduleManager';

const rootRoute = createRootRoute({ component: Outlet });
const settingsRoute = createRoute({ getParentRoute: () => rootRoute, path: '/settings/scheduled-tasks', component: ScheduleManager });
const chatRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/$environmentId/$threadId',
  component: () => <p data-testid="opened-chat">Opened {useRouterState({ select: state => state.location.pathname })}</p>,
});
const router = createRouter({
  routeTree: rootRoute.addChildren([settingsRoute, chatRoute]),
  history: createMemoryHistory({ initialEntries: ['/settings/scheduled-tasks'] }),
});

declare global {
  interface Window { __scheduleCalls: Array<{ method: string; params: unknown }>; __setScheduleMode(mode: string): void }
}
window.__scheduleCalls = [];
let mode = 'empty';
let ruleStatus = 'active';
window.__setScheduleMode = next => { mode = next; };
window.__TAURI_INTERNALS__ = {
  invoke: async (_command: string, args: { method: string; params: unknown }) => {
    window.__scheduleCalls.push(args);
    const { method, params } = args;
    if (method === 'hoh/schedule/list') {
      if (mode === 'error') throw new Error('synthetic list failure');
      return mode === 'empty' ? { items: [], total: 0 } : { items: [{
        id: 'schedule-fixture-local-only', title: 'Local fixture schedule', prompt: 'Synthetic fixture only; never execute.',
        kind: 'every', everySeconds: 3600, scheduledAt: '2026-12-02T09:00:00Z', status: ruleStatus, executionActive: false,
      }], total: 1 };
    }
    if (method === 'hoh/schedule/update') {
      ruleStatus = (params as { patch: { enabled: boolean } }).patch.enabled ? 'active' : 'paused';
      return { id: (params as { id: string }).id, status: ruleStatus };
    }
    if (method === 'hoh/schedule/run-now') {
      if (mode === 'pending') return { code: 'schedule_execution_pending' };
      return { executionActive: true };
    }
    if (method === 'hoh/schedule/history') {
      if (mode === 'history-error') throw new Error('synthetic history failure');
      return { id: (params as { id: string }).id, records: [{
        scheduledAt: '2026-12-02T08:00:00Z', deliveredAt: '2026-12-02T08:00:01Z',
        targetSessionId: 'fixture-session-only', prompt: 'Synthetic fixture delivery; never execute.',
      }] };
    }
    throw new Error(`Unexpected method ${method}`);
  },
} as typeof window.__TAURI_INTERNALS__;

createRoot(document.getElementById('root')!).render(<RouterProvider router={router} />);
