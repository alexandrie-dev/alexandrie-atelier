import { invoke, isTauri } from '@tauri-apps/api/core';
import { HOH_ENVIRONMENT_ID, type EnvironmentPlatform } from '../hoh-host/config.ts';

let enabled = false;
let folderDropEnabled = false;

export function configureNativeProjectPicker(platform: EnvironmentPlatform | undefined) {
  enabled = (platform?.os === 'darwin' || platform?.os === 'windows') && isTauri();
  folderDropEnabled = platform?.os === 'linux' && isTauri();
}

export function canDropNativeProjectFolder() {
  return folderDropEnabled;
}

export function nativeProjectPicker(environmentId: string | null): (() => Promise<string | null>) | undefined {
  if (enabled && environmentId === HOH_ENVIRONMENT_ID) return pickNativeProjectFolder;
}

export function pickNativeProjectFolder(initialPath?: string) {
  return invoke<string | null>('pick_folder', { initialPath: initialPath ?? null });
}
