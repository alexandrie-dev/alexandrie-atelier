import { isTauri } from '@tauri-apps/api/core';
import { ArrowUpRightIcon, RefreshCwIcon } from 'lucide-react';
import { useRef, useState } from 'react';
import { useStore } from 'zustand';
import { Button } from '~/components/ui/button';
import {
  Dialog, DialogDescription, DialogFooter, DialogHeader, DialogPopup, DialogTitle, DialogTrigger,
} from '~/components/ui/dialog';
import { SidebarMenuButton, SidebarMenuItem } from '~/components/ui/sidebar';
import { checkForUpdate, desktopUpdate, installUpdate, openUpdateReleases, retryUpdate, updateInProgress, type UpdateState } from '../desktop-update';

function updateMessage(state: UpdateState): string {
  switch (state.kind) {
    case 'idle':
      return 'Check GitHub for Atelier updates.';
    case 'checking':
      return 'Checking GitHub for updates…';
    case 'unsupportedInstall':
      return 'Install updates for this copy of Atelier from GitHub Releases.';
    case 'noRelease':
      return 'No stable release has been published yet.';
    case 'upToDate':
      return 'Atelier is up to date.';
    case 'rolledBack':
      return `The update did not complete. Your previous Atelier ${state.version} is running.`;
    case 'noCompatiblePackage':
      return `Atelier ${state.version} has no package for this system.`;
    case 'available':
      return `Atelier ${state.version} is available. Installing it restarts Atelier and interrupts running tasks.`;
    case 'manualUpdateAvailable':
      return manualUpdateMessage(state.version);
    case 'macosPreviewAvailable':
      return `Atelier ${state.version.split('-')[0]} Preview is available for macOS. Quit Atelier and replace Atelier.app in Applications with the downloaded Preview. Your data stays in its existing folder.`;
    case 'downloading':
      return state.receivedBytes !== undefined && state.totalBytes !== undefined
        ? `Downloading Atelier ${state.version}: ${formatBytes(state.receivedBytes)} of ${formatBytes(state.totalBytes)}.`
        : `Downloading Atelier ${state.version}…`;
    case 'installing':
      return `Checking package contents and installation space before installing Atelier ${state.version}…`;
    case 'restarting':
      return `Restarting in Atelier ${state.version}…`;
    case 'error':
      return state.message;
  }
}

export function SidebarUpdateButton() {
  const state = useStore(desktopUpdate);
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [linkFailed, setLinkFailed] = useState(false);
  if (!isTauri()) return null;

  const busy = updateInProgress(state);
  const macosPreview = state.kind === 'macosPreviewAvailable' ? state.version : undefined;
  const manualUpdate = state.kind === 'manualUpdateAvailable';
  const canOpenReleases = manualUpdate || Boolean(macosPreview)
    || state.kind === 'noCompatiblePackage' || state.kind === 'unsupportedInstall';

  function openReleases() {
    setLinkFailed(false);
    void openUpdateReleases()
      .catch(() => setLinkFailed(true));
  }

  return (
    <SidebarMenuItem className="ms-auto shrink-0">
      <Dialog
        open={open}
        onOpenChange={(next) => { setOpen(next); setLinkFailed(false); }}
      >
        <DialogTrigger
          render={
            <SidebarMenuButton
              ref={trigger}
              className="hoh-side__action"
              aria-label="Update"
              tooltip="Update"
              isActive={state.kind === 'available' || state.kind === 'manualUpdateAvailable'
                || state.kind === 'macosPreviewAvailable' || state.kind === 'rolledBack'}
            >
              <RefreshCwIcon
                aria-hidden
                data-hoh-update-icon=""
                className={busy ? 'motion-safe:animate-spin' : undefined}
              />
              <span data-hoh-rail-label="">Update</span>
            </SidebarMenuButton>
          }
        />
        <DialogPopup finalFocus={trigger}>
          <DialogHeader>
            <DialogTitle>Update Atelier</DialogTitle>
            <DialogDescription aria-live="polite">{updateMessage(state)}</DialogDescription>
            {(state.kind === 'error' || state.kind === 'rolledBack') && state.details ? (
              <details className="text-sm">
                <summary>Technical details</summary>
                <pre className="max-h-32 overflow-auto whitespace-pre-wrap break-words">{state.details}</pre>
              </details>
            ) : null}
            {linkFailed ? <p className="text-sm" role="alert">Could not open GitHub in your browser.</p> : null}
          </DialogHeader>
          <DialogFooter>
            {(state.kind === 'rolledBack' || (state.kind === 'error' && state.version)) && (
              <Button type="button" variant="outline" onClick={() => void checkForUpdate()}>
                Check for updates
              </Button>
            )}
            {state.kind === 'rolledBack' && (
              <Button type="button" variant="outline" onClick={openReleases}>
                GitHub Releases <ArrowUpRightIcon aria-hidden />
              </Button>
            )}
            {state.kind === 'available' ? (
              <Button type="button" onClick={() => void installUpdate()}>
                Install and restart
              </Button>
            ) : canOpenReleases ? (
              <Button type="button" onClick={openReleases}>
                {macosPreview ? 'Open macOS Preview' : manualUpdate ? 'Download the compatible package' : state.kind === 'unsupportedInstall' ? 'GitHub Releases' : 'View release packages'} <ArrowUpRightIcon aria-hidden />
              </Button>
            ) : state.kind === 'error' ? (
              <Button type="button" disabled={busy} onClick={() => void retryUpdate()}>
                {state.version ? 'Retry update' : 'Retry check'}
              </Button>
            ) : state.kind === 'rolledBack' ? (
              <Button type="button" variant="outline" onClick={() => setOpen(false)}>Continue with previous version</Button>
            ) : busy ? null : (
              <Button
                type="button"
                variant="outline"
                onClick={() => void checkForUpdate()}
              >
                Check for updates
              </Button>
            )}
          </DialogFooter>
        </DialogPopup>
      </Dialog>
    </SidebarMenuItem>
  );
}

function formatBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function manualUpdateMessage(version: string): string {
  return /Mac/i.test(navigator.platform)
    ? `Atelier ${version} is available. Download the macOS package, quit Atelier, and replace Atelier.app in Applications. Your data stays in its existing folder.`
    : `Atelier ${version} is available. Quit Atelier and extract the Linux package into a new folder. Keep the previous folder if you added files there. Your chats and settings stay in their existing folder.`;
}
