import { HOH_ENVIRONMENT_ID } from '../hoh-host/config';
import type { HohHost } from '../hoh-host/host';

declare global {
  interface Window {
    __HOH_PROJECT_ACTIONS__?: HohHost['projectActions'];
  }
}

export const PROJECT_ACTION_STARTED = 'atelier-project-action-started';

export function readProjectActions(environmentId: string) {
  return environmentId === HOH_ENVIRONMENT_ID ? window.__HOH_PROJECT_ACTIONS__ : undefined;
}

export function projectActionError(error: unknown) {
  return error instanceof Error ? error.message : typeof error === 'string' ? error : undefined;
}
