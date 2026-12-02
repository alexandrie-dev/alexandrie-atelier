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
