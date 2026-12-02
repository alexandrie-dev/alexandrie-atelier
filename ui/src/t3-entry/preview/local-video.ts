import { invoke, isTauri } from '@tauri-apps/api/core';
import { HOH_ENVIRONMENT_ID } from '../../hoh-host/config';

export function supportsLocalVideoPreview(environmentId: string | null): boolean {
  return environmentId === HOH_ENVIRONMENT_ID && isTauri() && navigator.platform.startsWith('Linux');
}

export async function readLocalVideoUrl(
  thread: { environmentId: string; threadId: string },
  path: string,
  mimeType: string,
): Promise<string | null> {
  if (!supportsLocalVideoPreview(thread.environmentId)) {
    return null;
  }
  try {
    const response = await invoke<ArrayBuffer | number[]>('read_video_asset', {
      sessionId: thread.threadId,
      path,
    });
    const bytes = Array.isArray(response) ? Uint8Array.from(response).buffer : response;
    if (!(bytes instanceof ArrayBuffer) || !bytes.byteLength) {
      throw new Error('The desktop returned an invalid video.');
    }
    return URL.createObjectURL(new Blob([bytes], { type: mimeType }));
  } catch (error) {
    throw typeof error === 'string' ? new Error(error) : error;
  }
}
