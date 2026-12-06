import { ProjectIconOverride } from '@t3tools/contracts';
import * as Schema from 'effect/Schema';

const decodeProjectIcon = Schema.decodeUnknownOption(ProjectIconOverride);

export function readProjectIcon(value: unknown): ProjectIconOverride | null | undefined {
  if (value === null) return null;
  const parsed = decodeProjectIcon(value);
  return parsed._tag === 'Some' ? parsed.value : undefined;
}

export function readProjectFaviconPath(value: unknown): string | null | undefined {
  if (value === null) return null;
  if (typeof value !== 'string' || value.length > 1024 || value !== value.trim()
    || !/\.(?:gif|jpe?g|png|webp)$/i.test(value) || /[\\\u0000-\u001f]/u.test(value)
    || /^[A-Za-z]:\//u.test(value) || value.split('/').some(part => !part || part === '.' || part === '..')) {
    return undefined;
  }
  return value;
}
