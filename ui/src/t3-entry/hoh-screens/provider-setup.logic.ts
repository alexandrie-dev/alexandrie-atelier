export type ProviderSetupCheck = 'checked' | 'failed';

export function setupActionLabel(open: boolean): 'Set up' | 'Hide setup' {
  return open ? 'Hide setup' : 'Set up';
}

export async function copySetupInstruction(
  clipboard: Pick<Clipboard, 'writeText'>,
  instruction: string,
): Promise<boolean> {
  try {
    await clipboard.writeText(instruction);
    return true;
  } catch {
    return false;
  }
}

export async function retryProviderSetupCheck<Environment extends string, Instance extends string>(
  refresh: (target: { environmentId: Environment; input: { instanceId: Instance } }) => Promise<{ _tag: string }>,
  environmentId: Environment,
  instanceId: Instance,
): Promise<ProviderSetupCheck> {
  try {
    const result = await refresh({ environmentId, input: { instanceId } });
    return result._tag === 'Success' ? 'checked' : 'failed';
  } catch {
    return 'failed';
  }
}

export function loginInstruction(driver: string, executable: string, windows: boolean): string {
  const quoted = windows
    ? "& '" + executable.replaceAll("'", "''") + "'"
    : "'" + executable.replaceAll("'", "'\\''") + "'";
  return quoted + (driver === 'claudeAgent' ? ' auth login' : ' login');
}

export async function installAndCheck<Environment extends string, Instance extends string>(
  invoke: (command: 'harness_setup', args: { request: { driver: string; action: 'install' } }) => Promise<unknown>,
  driver: string,
  refresh: (target: { environmentId: Environment; input: { instanceId: Instance } }) => Promise<{
    _tag: string;
    value?: { providers: readonly { instanceId: string; installed: boolean }[] };
  }>,
  environmentId: Environment,
  instanceId: Instance,
): Promise<boolean> {
  await invoke('harness_setup', { request: { driver, action: 'install' } });
  try {
    const result = await refresh({ environmentId, input: { instanceId } });
    return result._tag === 'Success' && !!result.value?.providers.some(p => p.instanceId === instanceId && p.installed);
  } catch {
    return false;
  }
}
