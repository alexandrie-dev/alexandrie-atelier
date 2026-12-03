import type { EnvironmentId, ServerProvider, ServerSettings } from '@t3tools/contracts';
import { useGT } from 'gt-react';
import { useState } from 'react';
import { CopyIcon } from 'lucide-react';
import { Button } from '~/components/ui/button';
import { SettingsRow, SettingsSection } from '~/components/settings/settingsLayout';
import { useEnvironment, usePrimaryEnvironmentId } from '~/state/environments';
import { useAtomCommand } from '~/state/use-atom-command';
import { serverEnvironment } from '~/state/server';
import {
  resolveOnboardingProviderInstallCommand,
  resolveOnboardingProviderLoginCommand,
} from '~/onboarding/providerReadiness.logic';
import { HOH_ENVIRONMENT_ID } from '../../hoh-host/config';
import { PiSetup } from './PiSetup';
import { copySetupInstruction, retryProviderSetupCheck, setupActionLabel } from './provider-setup.logic';

export function ProviderSetup({
  provider,
  environmentId: requestedEnvironmentId,
  readOnly = false,
}: {
  readonly provider: ServerProvider | undefined;
  readonly environmentId?: EnvironmentId | undefined;
  readonly readOnly?: boolean | undefined;
}) {
  const gt = useGT();
  const primaryEnvironmentId = usePrimaryEnvironmentId();
  const environmentId = requestedEnvironmentId ?? primaryEnvironmentId;
  const environment = useEnvironment(environmentId);
  const settings: ServerSettings | undefined = environment?.serverConfig?.settings;
  if (!provider || !environment || !settings) return null;
  if (provider.driver === 'pi' && provider.installed && environment.environmentId === HOH_ENVIRONMENT_ID) {
    return <SettingsSection title={gt('Setup')}>
      <SettingsRow title={gt('Pi configuration')} description={gt('Manage provider API keys, custom models, and defaults for new Pi sessions.')}
        control={<PiSetup provider={provider} environmentId={environment.environmentId} readOnly={readOnly} />} />
    </SettingsSection>;
  }
  if (provider.status === 'ready') return null;
  if (!provider.installed && provider.status === 'warning') return null;
  const { driver } = provider;
  if (driver !== 'claudeAgent' && driver !== 'codex' && driver !== 'pi' && driver !== 'kimi') return null;
  if (driver === 'kimi' && !provider.installed && !provider.unavailableReason) return null;
  if (provider.installed && provider.setup?.canAuthenticate && provider.auth.status === 'unauthenticated') return null;

  const title = provider.unavailableReason ? null : !provider.installed
    ? gt('Install the CLI')
    : driver === 'pi' && provider.version
      ? gt('Open Pi and configure a model')
      : provider.auth.status === 'unauthenticated'
        ? driver === 'kimi' ? gt('Sign in to Kimi Code') : gt('Sign in to the CLI')
        : driver === 'kimi'
          ? gt('Check Kimi Code sign-in')
        : null;
  const platform = environment.serverConfig.environment.platform.os;
  const command = !title ? null : !provider.installed
    ? driver === 'pi'
      ? 'npm install -g @earendil-works/pi-coding-agent@1.6'
      : resolveOnboardingProviderInstallCommand(driver, platform)
    : driver === 'pi'
      ? 'pi'
      : driver === 'kimi'
        ? 'kimi login'
        : resolveOnboardingProviderLoginCommand(provider, settings, platform);

  return (
    <ProviderCliInstructions
      title={title ?? gt('Check provider status')}
      command={command}
      environmentId={environment.environmentId}
      instanceId={provider.instanceId}
      readOnly={readOnly}
    />
  );
}

export function ProviderWelcomeSetup({
  provider,
  environmentId,
  readOnly = false,
}: {
  readonly provider: ServerProvider;
  readonly environmentId: EnvironmentId;
  readonly readOnly?: boolean | undefined;
}) {
  const gt = useGT();
  const environment = useEnvironment(environmentId);
  const platform = environment?.serverConfig?.environment.platform.os;
  if (!environment || !platform || (provider.driver !== 'claudeAgent' && provider.driver !== 'codex' && provider.driver !== 'pi' && provider.driver !== 'kimi')) return null;
  if (!provider.installed && provider.status === 'warning') return null;
  if (provider.driver === 'kimi' && !provider.installed && !provider.unavailableReason) return null;
  const command = provider.unavailableReason ? null : provider.installed
    ? (provider.driver === 'kimi' && provider.auth.status !== 'authenticated' ? 'kimi login' : null)
    : provider.driver === 'pi'
      ? 'npm install -g @earendil-works/pi-coding-agent@1.6'
      : resolveOnboardingProviderInstallCommand(provider.driver, platform);
  return (
    <ProviderCliInstructions
      title={!command ? gt('Check provider status') : !provider.installed ? gt('Install the CLI') : gt('Sign in to Kimi Code')}
      command={command}
      environmentId={environmentId}
      instanceId={provider.instanceId}
      readOnly={readOnly}
      compact
    />
  );
}

function ProviderCliInstructions({
  title,
  command,
  environmentId,
  instanceId,
  readOnly = false,
  compact = false,
}: {
  readonly title: string;
  readonly command: string | null;
  readonly environmentId: EnvironmentId;
  readonly instanceId: ServerProvider['instanceId'];
  readonly readOnly?: boolean;
  readonly compact?: boolean;
}) {
  const gt = useGT();
  const [copied, setCopied] = useState(false);
  const [checking, setChecking] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const [checkMessage, setCheckMessage] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const refreshProviders = useAtomCommand(serverEnvironment.refreshProviders, {
    reportFailure: false,
    reportDefect: false,
  });

  const controls = (
    <div className="flex min-w-0 flex-col items-end gap-2">
      {command ? <Button size="sm" variant="outline" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        {gt(setupActionLabel(open))}
      </Button> : null}
      {open && command ? <>
        <p className="max-w-80 text-right text-xs text-muted-foreground">{gt('Run this command in a terminal, then check the provider status here.')}</p>
        <code className="max-w-full select-text break-all rounded-md border border-border bg-muted/40 px-2 py-1 text-xs">{command}</code>
        <Button size="sm" variant="outline" disabled={readOnly} onClick={() => {
          void copySetupInstruction(navigator.clipboard, command).then((success) => {
            setCopied(success);
            setCopyError(!success);
          });
        }}>
          <CopyIcon className="size-3.5" />
          {copied ? gt('Copied') : gt('Copy instruction')}
        </Button>
        {copyError ? <p role="alert" className="text-xs text-destructive">{gt('Could not copy. Select the command above and copy it manually.')}</p> : null}
      </> : null}
      {open || !command ? <>
        <Button size="sm" variant={command ? "ghost" : "outline"} disabled={readOnly || checking} onClick={() => {
          setChecking(true);
          setCheckMessage(null);
          void retryProviderSetupCheck(refreshProviders, environmentId, instanceId).then((result) => {
            setChecking(false);
            setCheckMessage(result === 'checked' ? gt('Provider status checked.') : gt('Could not refresh provider status. Try again.'));
          });
        }}>
          {checking ? gt('Checking…') : gt('Retry check')}
        </Button>
        {checkMessage ? <p role="status" className="text-xs text-muted-foreground">{checkMessage}</p> : null}
      </> : null}
    </div>
  );

  if (compact) return (
    <div className="flex flex-col items-end gap-1">
      {command ? <p className="max-w-56 text-right text-xs text-muted-foreground">{gt('This provider requires terminal setup.')}</p> : null}
      {controls}
    </div>
  );
  return (
    <SettingsSection title={gt('Setup')}>
      <SettingsRow
        title={title}
        description={command
          ? gt('Setup requires a terminal. Open the instructions to get started.')
          : gt('Check the connection to see whether this provider is ready.')}
        control={controls}
      />
    </SettingsSection>
  );
}
