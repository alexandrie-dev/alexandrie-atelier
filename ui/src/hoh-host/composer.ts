// What T3's composer offers beyond text (HOH-41 package 1): `/` and `$` (the commands and skills the selected
// harness declares for the folder, `hoh/executor/commands`), `@` (the folder's files, `hoh/workspace/entries`)
// and pictures (T3 uploads them: `attachments.createUploadUrl`, then the bytes to that address; the older
// `assets.persistChatAttachments` with data URLs too; then the bytes go to the engine with `session/prompt`).

import type { HohExecutor } from './config.ts';

/** T3's send-turn limits (packages/contracts/src/chatAttachment.ts). */
export const MAX_ATTACHMENTS = 100;
export const MAX_FILE_BYTES = 50 * 1024 * 1024;
export const MAX_TOTAL_FILE_BYTES = 80 * 1024 * 1024;
export const FILE_CHUNK_BYTES = 1024 * 1024;
export const MAX_IMAGE_BYTES = 10 * 1024 * 1024;
export const MAX_TOTAL_IMAGE_BYTES = 80 * 1024 * 1024;
/** Host-wide memory guard for uploads held across independent chat drafts. */
export const MAX_KEPT_ATTACHMENTS = 200;
export const MAX_KEPT_ATTACHMENT_BYTES = 256 * 1024 * 1024;
const MAX_IMAGE_DATA_URL_CHARS = 14_000_000;
/** The picture types Claude takes (`PROVIDER_SEND_TURN_SUPPORTED_IMAGE_MIME_TYPES`); the engine's store takes the same four. */
export const IMAGE_TYPES: ReadonlySet<string> = new Set(['image/gif', 'image/jpeg', 'image/png', 'image/webp']);

/** A picture the window gave, kept until its message goes to the engine (which keeps its own copy). */
export interface KeptImage { readonly type: 'image'; readonly id: string; readonly name: string; readonly mimeType: string; readonly sizeBytes: number; readonly data: string }

/** The decoded size of canonical base64, or null when it is not canonical base64. */
function base64Bytes(data: string): number | null {
  if (data.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(data)) return null;
  const padding = data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0;
  return (data.length / 4) * 3 - padding;
}

/**
 * T3's `assets.persistChatAttachments` checks (apps/server ws.ts, contracts' limits) for pictures sent as data URLs:
 * the type is one Claude takes, the URL's type is the one named, the bytes are base64 of exactly `sizeBytes`, at most
 * 10 MiB a picture, 80 MiB and 100 pictures in all. The answer is the pictures to keep, or T3's words for the refusal.
 */
export function readUploads(attachments: unknown, newId: () => string): { images: KeptImage[] } | { error: string } {
  const list = Array.isArray(attachments) ? attachments : [];
  if (list.length > MAX_ATTACHMENTS) return { error: `You can attach up to ${MAX_ATTACHMENTS} files per message or question response.` };
  const images: KeptImage[] = [];
  let total = 0;
  for (const entry of list) {
    const name = typeof entry?.name === 'string' && entry.name.trim() ? entry.name.trim().slice(0, 255) : 'image';
    const mimeType = typeof entry?.mimeType === 'string' ? entry.mimeType.trim().toLowerCase() : '';
    if (entry?.type !== 'image') return { error: 'Files must be attached through the upload endpoint.' };
    if (!IMAGE_TYPES.has(mimeType)) return { error: `'${name}' is not a supported image type. Attach GIF, JPEG, PNG, or WebP images.` };
    const sizeBytes = entry.sizeBytes;
    if (typeof sizeBytes !== 'number' || !Number.isInteger(sizeBytes) || sizeBytes < 1) return { error: `Attachment ${name} has an invalid image payload.` };
    if (sizeBytes > MAX_IMAGE_BYTES) return { error: `'${name}' is too large to attach: a picture can be up to 10 MiB.` };
    const dataUrl = typeof entry.dataUrl === 'string' ? entry.dataUrl.trim() : '';
    if (dataUrl.length > MAX_IMAGE_DATA_URL_CHARS) return { error: `'${name}' is too large to attach: a picture can be up to 10 MiB.` };
    const parsed = /^data:([^;,]+);base64,(.*)$/s.exec(dataUrl);
    if (!parsed || parsed[1].trim().toLowerCase() !== mimeType) return { error: `Attachment ${name} has an invalid image payload.` };
    const data = parsed[2];
    const bytes = base64Bytes(data);
    if (bytes === null) return { error: `Attachment ${name} is not valid base64.` };
    if (bytes !== sizeBytes) return { error: `Attachment ${name} size does not match its payload.` };
    total += bytes;
    if (total > MAX_TOTAL_IMAGE_BYTES) return { error: 'Images can total up to 80 MiB per message or question response. Use smaller images or send fewer at once.' };
    const id = typeof entry.id === 'string' && /^[a-z0-9_-]{1,128}$/i.test(entry.id) ? entry.id : newId();
    images.push({ type: 'image', id, name, mimeType, sizeBytes, data });
  }
  return { images };
}

/** T3's upload address for a minted picture (contracts/assets.ts `AttachmentCreateUploadUrlResult`). */
export const UPLOAD_PATH = /^\/api\/attachments\/upload\/([\w.-]{1,256})$/;
/** How long a minted address takes the bytes (T3 `ATTACHMENT_UPLOAD_URL_TTL_MS`). */
export const UPLOAD_TTL_MS = 10 * 60_000;

export interface UploadSlot {
  readonly type: 'image' | 'file';
  readonly name: string;
  readonly mimeType: string;
  readonly sizeBytes: number;
  readonly expiresAt: number;
  receiving?: boolean;
}

export interface KeptFile {
  readonly type: 'file';
  readonly id: string;
  readonly name: string;
  readonly mimeType: string;
  readonly sizeBytes: number;
  readonly blob: Blob;
}

export type KeptAttachment = KeptImage | KeptFile;

export const attachmentIdPattern = /^[a-z0-9_-]{1,128}$/i;
export const attachmentMimePattern = /^[a-z0-9!#$&^_.+-]+\/[a-z0-9!#$&^_.+-]+(?:;[\x20-\x7e]+)?$/i;

export function uploadSlot(input: any, kept: { count: number; bytes: number }, expiresAt: number): { slot: UploadSlot } | { error: string } {
  const type = input?.type === 'file' ? 'file' : 'image';
  const name = typeof input?.name === 'string' && input.name.trim() ? input.name.trim().slice(0, 255) : type;
  const mimeType = typeof input?.mimeType === 'string' ? input.mimeType.trim().toLowerCase() : '';
  const sizeBytes = input?.sizeBytes;
  if (type === 'image' && !IMAGE_TYPES.has(mimeType)) return { error: `'${name}' is not a supported image type. Attach GIF, JPEG, PNG, or WebP images.` };
  if (type === 'file' && (mimeType.length > 100 || !attachmentMimePattern.test(mimeType))) return { error: `Attachment ${name} has an invalid MIME type.` };
  if (typeof sizeBytes !== 'number' || !Number.isInteger(sizeBytes) || sizeBytes < 1) return { error: `Attachment ${name} is empty or could not be read.` };
  const maxBytes = type === 'file' ? MAX_FILE_BYTES : MAX_IMAGE_BYTES;
  if (sizeBytes > maxBytes) return { error: `'${name}' is too large to attach: a ${type === 'image' ? 'picture' : 'file'} can be up to ${maxBytes / 1024 ** 2} MiB.` };
  if (kept.count >= MAX_KEPT_ATTACHMENTS || kept.bytes + sizeBytes > MAX_KEPT_ATTACHMENT_BYTES) {
    return { error: 'The window is holding too many unsent attachments. Send or remove some attachments before adding more.' };
  }
  return { slot: { type, name, mimeType, sizeBytes, expiresAt } };
}

export interface FileAttachmentReference {
  readonly attachmentId: string;
  readonly name: string;
  readonly bytes: number;
}

export interface ShownFile {
  readonly type: 'file';
  readonly id: string;
  readonly name: string;
  readonly mimeType: string;
  readonly sizeBytes: number;
  readonly source?: { readonly _tag: 'pasted-text' };
  readonly contextId?: string;
}

export function journalFiles(blocks: unknown): { file: ShownFile; reference: FileAttachmentReference }[] {
  if (!Array.isArray(blocks)) return [];
  return blocks.flatMap(block => {
    if (block?.type !== 'file') return [];
    const reference = block.attachment;
    const display = block.display;
    if (typeof reference?.attachmentId !== 'string' || !/^sha256:[a-f0-9]{64}$/.test(reference.attachmentId)
      || typeof reference.name !== 'string' || !reference.name || reference.name.length > 255
      || !Number.isSafeInteger(reference.bytes) || reference.bytes < 1 || reference.bytes > MAX_FILE_BYTES
      || typeof display?.id !== 'string' || !attachmentIdPattern.test(display.id)
      || typeof display.mimeType !== 'string' || display.mimeType.length > 100 || !attachmentMimePattern.test(display.mimeType)) return [];
    return [{
      reference: { attachmentId: reference.attachmentId, name: reference.name, bytes: reference.bytes },
      file: {
        type: 'file', id: display.id, name: reference.name, mimeType: display.mimeType, sizeBytes: reference.bytes,
        ...(display.pastedText === true ? { source: { _tag: 'pasted-text' as const } } : {}),
        ...(typeof display.contextId === 'string' && attachmentIdPattern.test(display.contextId) ? { contextId: display.contextId } : {}),
      },
    }];
  });
}

export function bytesOfBase64(data: string): Uint8Array<ArrayBuffer> {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

/** The bytes of a picture as the engine takes them (`session/prompt` image blocks): base64. */
export function base64Of(bytes: Uint8Array): string {
  let text = '';
  for (let at = 0; at < bytes.length; at += 0x8000) text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  return btoa(text);
}

/** The engine's answer to `hoh/executor/commands` as T3's workspace snapshot of that folder (contracts/server.ts). */
export function workspaceSnapshot(cwd: string, checkedAt: string, found: any) {
  const list = (value: unknown) => (Array.isArray(value) ? value : []).filter((entry: any) => typeof entry?.name === 'string' && entry.name.trim());
  return {
    cwd, checkedAt,
    slashCommands: list(found?.commands).map((command: any) => ({
      name: command.name.trim(),
      ...(typeof command.description === 'string' && command.description.trim() ? { description: command.description.trim() } : {}),
      ...(typeof command.argumentHint === 'string' && command.argumentHint.trim() ? { input: { hint: command.argumentHint.trim() } } : {}),
    })),
    // The engine exposes skill names, so there is no instruction file to open here.
    skills: list(found?.skills).map((skill: any) => ({
      name: skill.name.trim(), path: `hoh-skill:${skill.name.trim()}`, enabled: true,
      ...(typeof skill.description === 'string' && skill.description.trim() ? { description: skill.description.trim() } : {}),
    })),
    ...(typeof found?.skillsError === 'string' && found.skillsError.trim() ? { skillsError: found.skillsError.trim() } : {}),
  };
}

/** T3's skill mention (packages/shared composerInlineTokens.ts, ClaudeSkillDispatch.ts): `$name`, not an amount like `$5k`. */
const SKILL_MENTION = /(^|\s)\p{Sc}(?![0-9][0-9_]*(?:[kKmMbBtT]|[eE][0-9]+)?(?:\s|$))(?=[a-zA-Z0-9:_-]*[a-zA-Z])([a-zA-Z0-9][a-zA-Z0-9:_-]*)(?=\s|$)/gu;

/** Keep the user's words in the chat and use the selected harness's native skill syntax for sending. */
export function skillsAsCommands(text: string, skills: ReadonlySet<string>, executor: HohExecutor): string {
  if (!skills.size) return text;
  const input = executor === 'codex' ? text : text.trimStart();
  if (executor === 'claude' && [...input.matchAll(SKILL_MENTION)].filter(match => skills.has(match[2])).length > 1) {
    return text;
  }
  const prefix = executor === 'codex' ? '$' : executor === 'pi' ? '/skill:' : '/';
  const sent = input.replace(SKILL_MENTION, (whole, before: string, name: string, offset: number) => {
    // Pi expands only a leading skill. Claude splits inline mentions in its native adapter.
    if (!skills.has(name) || (executor !== 'codex' && (offset !== 0 || before !== ''))) return whole;
    return `${before}${prefix}${name}`;
  });
  return sent === input ? text : sent;
}

function fnv1a64(value: string): string {
  let forward = 0x811c9dc5;
  let reverse = 0x9dc5811c;
  for (let index = 0; index < value.length; index += 1) {
    forward ^= value.charCodeAt(index);
    forward = Math.imul(forward, 0x01000193) >>> 0;
    reverse ^= value.charCodeAt(value.length - 1 - index);
    reverse = Math.imul(reverse, 0x01000193) >>> 0;
  }
  return `${forward.toString(16).padStart(8, '0')}${reverse.toString(16).padStart(8, '0')}`;
}

function imageContextId(imageId: string): string {
  const producerId = `image_${imageId}`;
  if (/^[a-z0-9_-]{1,128}$/i.test(producerId)) return producerId;
  const slug = producerId.replace(/[^a-z0-9_-]+/gi, '-').replace(/^-+|-+$/g, '').slice(0, 48);
  return `${slug || 'ctx'}-${fnv1a64(producerId)}`;
}

const IMAGE_CONTEXT_REFERENCE = /!\[([^\[\]\n]{0,512})\]\(t3-context:\/\/v1\/image\/([a-z0-9_-]{1,128})\)/gi;

const FILE_CONTEXT_REFERENCE = /\[[^\[\]\n]{0,512}\]\(t3-context:\/\/v1\/file\/[a-z0-9_-]{1,128}\)/gi;

export function stripAttachmentContextReferences(text: string): string {
  return text.replace(IMAGE_CONTEXT_REFERENCE, '').replace(FILE_CONTEXT_REFERENCE, '');
}

/** Remove only T3 image references whose bytes are already carried by this turn's image blocks. */
export function stripAttachedImageReferences(text: string, imageIds: readonly string[], context?: { records?: unknown }): string {
  if (!imageIds.length) return text;
  const attached = new Set(imageIds.map(imageContextId));
  // The editor inserts a draft context ID, while the upload assigns the attachment ID.
  const uploads = new Set(imageIds);
  if (Array.isArray(context?.records)) {
    for (const record of context.records) {
      if (record?.kind === 'image' && typeof record.contextId === 'string' && uploads.has(record.attachmentId)) {
        attached.add(record.contextId);
      }
    }
  }
  return text.replace(IMAGE_CONTEXT_REFERENCE, (reference, _label: string, contextId: string) => attached.has(contextId) ? '' : reference).trim();
}

const IMAGE_EXTENSIONS = /\.(png|jpe?g|gif|webp|svg|ico|bmp|avif)$/i;

/** T3's `projects.searchEntries` filters (`kind`, `imageOnly`) over the engine's answer. */
export function searchAnswer(found: any, kind: unknown, imageOnly: unknown) {
  const entries = (Array.isArray(found?.entries) ? found.entries : [])
    .filter((entry: any) => typeof entry?.path === 'string'
      && entry.path.trim()
      && entry.path === entry.path.trim()
      && !entry.path.startsWith('/')
      && !entry.path.includes('\\')
      && !entry.path.split('/').includes('..')
      && (entry.kind === 'file' || entry.kind === 'directory'))
    .filter((entry: any) => kind !== 'file' && kind !== 'directory' ? true : entry.kind === kind)
    .filter((entry: any) => imageOnly !== true || (entry.kind === 'file' && IMAGE_EXTENSIONS.test(entry.path)))
    .map((entry: any) => ({ path: entry.path, kind: entry.kind }));
  return { entries, truncated: found?.truncated === true };
}
