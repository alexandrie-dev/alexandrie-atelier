export const USAGE_EXECUTORS = ['codex', 'claude', 'kimi', 'pi'] as const;
export type UsageExecutor = typeof USAGE_EXECUTORS[number];

export function visibleUsageExecutors(hiddenProviders: ReadonlySet<string>): UsageExecutor[] {
  return USAGE_EXECUTORS.filter(executor => !hiddenProviders.has(executor));
}

export function usageLimitCheckExecutors(visibleExecutors: readonly UsageExecutor[]): Exclude<UsageExecutor, 'pi'>[] {
  return visibleExecutors.filter((executor): executor is Exclude<UsageExecutor, 'pi'> => executor !== 'pi');
}

export function usageDateTimeFormat(
  locale: string,
  timestampFormat: 'locale' | '12-hour' | '24-hour',
): Intl.DateTimeFormat {
  return new Intl.DateTimeFormat(locale, {
    month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit',
    ...(timestampFormat === 'locale' ? {} : { hour12: timestampFormat === '12-hour' }),
  });
}

export async function tryOpenExternal(openExternal: () => Promise<void>): Promise<boolean> {
  try {
    await openExternal();
    return true;
  } catch {
    return false;
  }
}
