import { invoke, isTauri } from '@tauri-apps/api/core';
import type { EnvironmentId, ExecutionEnvironmentPlatformOs, ServerProvider } from '@t3tools/contracts';
import { useGT } from 'gt-react';
import { useState, useEffect } from 'react';
import { CopyIcon, DownloadIcon, TerminalIcon } from 'lucide-react';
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
import { copySetupInstruction, retryProviderSetupCheck, setupActionLabel, loginInstruction, installAndCheck } from './provider-setup.logic';

function manualInstall(driver: string, platform: ExecutionEnvironmentPlatformOs) {
  switch (driver) {
    case 'pi': return 'npm install -g @earendil-works/pi-coding-agent@1.6';
    case 'kimi': return 'npm install -g @moonshot-ai/kimi-code';
    case 'claudeAgent':
    case 'codex': return resolveOnboardingProviderInstallCommand(driver, platform);
    default: return null;
  }
}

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
  if (!provider || !environment?.serverConfig) return null;
  const { settings } = environment.serverConfig;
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
    ? manualInstall(driver, platform)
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
      provider={provider}
      windows={platform === 'windows'}
      key={provider.instanceId + String(provider.installed)}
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
  const command = provider.unavailableReason ? null : provider.installed
    ? (provider.driver === 'kimi' && provider.auth.status !== 'authenticated' ? 'kimi login' : null)
    : manualInstall(provider.driver, platform);
  return (
    <ProviderCliInstructions
      title={!command ? gt('Check provider status') : !provider.installed ? gt('Install the CLI') : gt('Sign in to Kimi Code')}
      command={command}
      environmentId={environmentId}
      provider={provider}
      windows={platform === 'windows'}
      key={provider.instanceId + String(provider.installed)}
      readOnly={readOnly}
      compact
    />
  );
}

function ProviderCliInstructions({
  title,
  command: instruction,
  environmentId,
  provider,
  windows,
  readOnly = false,
  compact = false,
}: {
  readonly title: string;
  readonly command: string | null;
  readonly environmentId: EnvironmentId;
  readonly provider: ServerProvider;
  readonly windows: boolean;
  readonly readOnly?: boolean;
  readonly compact?: boolean;
}) {
  const gt = useGT();
  const { driver, instanceId } = provider;
  const local = environmentId === HOH_ENVIRONMENT_ID && isTauri() && !document.documentElement.dataset.atelierLan;
  const installable = local && !provider.installed && !provider.unavailableReason;
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [managedPath, setManagedPath] = useState<string | null>(null);
  useEffect(() => {
    if (!local || !provider.installed || !instruction) return;
    let active = true;
    void invoke<string | null>('harness_setup', { request: { driver, action: 'locate' } })
      .then(path => { if (active) setManagedPath(path); }).catch(() => undefined);
    return () => { active = false; };
  }, [local, driver, provider.installed, instruction]);
  const command = managedPath ? loginInstruction(driver, managedPath, windows) : instruction;
  const [copied, setCopied] = useState(false);
  const [checking, setChecking] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const [checkMessage, setCheckMessage] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<boolean | null>(null);
  const open = expanded ?? (managedPath !== null && !compact);
  const refreshProviders = useAtomCommand(serverEnvironment.refreshProviders, {
    reportFailure: false,
    reportDefect: false,
  });

  async function install() {
    if (installing || readOnly || !installable) return;
    setInstalling(true);
    setError(null);
    setCheckMessage(null);
    try {
      const detected = await installAndCheck(
        invoke, driver, refreshProviders, environmentId, instanceId,
      );
      if (!detected) setError(gt('Downloaded, but Atelier could not detect the CLI. Retry the check.'));
    } catch (reason) {
      setError(typeof reason === 'string' ? reason : gt('Installation failed. Try again.'));
    } finally {
      setInstalling(false);
    }
  }

  const controls = (
    <div className="flex min-w-0 max-w-80 flex-col items-end gap-2">
      <div className="flex flex-wrap items-center justify-end gap-1">
        {installable && <Button size={compact ? 'xs' : 'sm'} variant="outline" type="button"
          disabled={readOnly || installing || checking} aria-busy={installing}
          aria-label={gt('Download and install {agent} CLI', { agent: provider.displayName ?? driver })}
          onClick={() => void install()}>
          <DownloadIcon className="size-3.5" />
          {installing ? gt('Installing CLI…') : gt('Download CLI')}
        </Button>}
        {command && <Button size={installable && compact ? 'icon-xs' : 'sm'}
          variant={installable ? 'ghost-muted' : 'outline'} aria-expanded={open}
          title={installable ? gt('Manual setup') : undefined}
          aria-label={installable ? gt('Manual setup for {agent}', { agent: provider.displayName ?? driver }) : undefined}
          onClick={() => setExpanded(!open)}>
          {installable ? compact ? <TerminalIcon /> : gt('Manual setup') : gt(setupActionLabel(open))}
        </Button>}
      </div>
      {error && <p role="alert" className="max-w-56 text-right text-xs break-words text-destructive">{error}</p>}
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
      {open || !command || error ? <>
        <Button size="sm" variant={command ? "ghost" : "outline"} disabled={readOnly || checking || installing} onClick={() => {
          setError(null);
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
    <div className="flex max-w-[min(13rem,48vw)] flex-col items-end gap-1">
      {command && !installable ? <p className="max-w-56 text-right text-xs text-muted-foreground">{gt('This provider requires terminal setup.')}</p> : null}
      {controls}
    </div>
  );
  return (
    <SettingsSection title={gt('Setup')}>
      <SettingsRow
        title={title}
        description={installable
          ? gt('Download and install in your Atelier profile.')
          : managedPath
            ? gt('Use the full path to sign in with the CLI installed by Atelier.')
            : command
              ? gt('Setup requires a terminal. Open the instructions to get started.')
              : gt('Check the connection to see whether this provider is ready.')}
        control={controls}
      />
    </SettingsSection>
  );
}
