// ServerProvider requires an ISO timestamp even before the first probe finishes.
export const NEVER_CHECKED = '1970-01-01T00:00:00.000Z';
export function completedCheckTime(value: string | null): string | null {
  return value === NEVER_CHECKED ? null : value;
}
