// Port of T3 Code apps/server/src/htmlRender/HtmlRender.ts (MIT, see NOTICE).
import { constants } from 'node:fs';
import { open } from 'node:fs/promises';
import { isAbsolute } from 'node:path';
import { injectHtmlRenderBootstrap } from '../../src/t3/base/shared/htmlRender.ts';

const MiB = 1024 * 1024;
const pageLimit = 25 * MiB;
const imageLimit = 10 * MiB;
const images = /(["'\x60])((?:\/(?!\/)|[a-z]:[\\/])(?:(?!\1)[^\r\n]){0,2048}?\.(?:png|jpe?g|gif|webp|avif|svg|bmp|ico))\1|url\(\s*((?:\/(?!\/)|[a-z]:[\\/])[^\s"'\x60()]{0,2048}?\.(?:png|jpe?g|gif|webp|avif|svg|bmp|ico))\s*\)/gid;
const styles = /<!--[\s\S]*?(?:-->|$)|<style\b[^>]*(?:>|$)([\s\S]*?)(?:<\/style\s*>|$)|\sstyle\s*=\s*(?:"([^"]*)(?:"|$)|'([^']*)(?:'|$)|([^\s>]+))/gi;
const viewportHeight = /(?<![\w.+/])(?:\d+(?:\.\d+)?|\.\d+)[sld]?vh(?![\w-])/i;

const after = (text, token, from) => {
  const at = text.indexOf(token, from);
  return at === -1 ? -1 : at + token.length;
};

const hasSvgRoot = (text) => {
  let at = 0;
  while (at !== -1) {
    while (/\s/.test(text.charAt(at))) at += 1;
    if (text.startsWith('<?', at)) at = after(text, '?>', at + 2);
    else if (text.startsWith('<!--', at)) at = after(text, '-->', at + 4);
    else if (text.slice(at, at + 9).toLowerCase() === '<!doctype') at = afterDoctype(text, at + 9);
    // XML names are case-sensitive, and only these characters can end one here.
    else return /^<svg[ \t\r\n/>]/.test(text.slice(at, at + 5));
  }
  return false;
};

const afterDoctype = (text, from) => {
  let inSubset = false;
  let at = from;
  while (at !== -1 && at < text.length) {
    const char = text[at];
    if (char === '"' || char === "'") at = after(text, char, at + 1);
    else if (inSubset && text.startsWith('<!--', at)) at = after(text, '-->', at + 4);
    else if (inSubset && text.startsWith('<?', at)) at = after(text, '?>', at + 2);
    else if (char === '>' && !inSubset) return at + 1;
    else {
      if (char === '[') inSubset = true;
      else if (char === ']') inSubset = false;
      at += 1;
    }
  }
  return -1;
};

function imageType(bytes) {
  const head = bytes.toString('latin1', 0, 12);
  if (head.startsWith('\x89PNG\r\n\x1a\n')) return 'image/png';
  if (head.startsWith('\xff\xd8\xff')) return 'image/jpeg';
  if (head.startsWith('GIF8')) return 'image/gif';
  if (head.startsWith('RIFF') && head.endsWith('WEBP')) return 'image/webp';
  if (head.startsWith('\0\0\x01\0')) return 'image/x-icon';
  if (head.startsWith('BM') && head.slice(6, 10) === '\0\0\0\0') return 'image/bmp';
  if (/^ftyp(avif|avis|mif1)$/.test(head.slice(4))) return 'image/avif';
  if (hasSvgRoot(bytes.toString('utf8', 0, 4096))) return 'image/svg+xml';
}

async function readFile(path, limit) {
  const file = await open(path, constants.O_RDONLY | constants.O_NONBLOCK);
  try {
    const stat = await file.stat();
    if (!stat.isFile() || stat.size > limit) throw new Error('Expected a regular file up to ' + limit / MiB + ' MiB.');
    const data = Buffer.alloc(stat.size);
    for (let offset = 0; offset < data.length;) {
      const { bytesRead } = await file.read(data, offset, data.length - offset);
      if (!bytesRead) throw new Error('The file changed while being read.');
      offset += bytesRead;
    }
    return data;
  } finally { await file.close(); }
}

export async function preparePage({ html, path }, fullAccess) {
  if ((path === undefined) === (html === undefined)) throw new Error('Pass exactly one of html or path.');
  if (path !== undefined) {
    if (!fullAccess) throw new Error('Only full-access chats may pass a path. Pass inline html.');
    if (typeof path !== 'string' || !isAbsolute(path) || !/\.html?$/i.test(path)) throw new Error('Expected an absolute HTML file path.');
    html = new TextDecoder('utf-8', { fatal: true }).decode(await readFile(path, pageLimit));
    if (!/^\s*<(?:!doctype\s+html|html)[\s>]/i.test(html)) throw new Error('Expected an HTML document.');
  } else if (typeof html !== 'string' || !html.trim() || html.length > 512_000) {
    throw new Error('Provide nonempty inline HTML up to 512,000 characters.');
  }
  for (const [, sheet, double, single, bare] of html.matchAll(styles)) {
    if (viewportHeight.test(sheet ?? double ?? single ?? bare ?? '')) {
      throw new Error('Use content or pixel heights. Viewport-height units would resize the chat frame in a loop.');
    }
  }
  html = injectHtmlRenderBootstrap(html);
  const loaded = new Map(), missing = new Set(), parts = [];
  let cursor = 0, size = Buffer.byteLength(html);
  for (const match of html.matchAll(images)) {
    const [start, end] = match.indices[2] ?? match.indices[3];
    const path = html.slice(start, end);
    if (!fullAccess) throw new Error('Use data URLs for local images outside full-access chats.');
    if (!loaded.has(path) && !missing.has(path)) {
      const bytes = await readFile(path, imageLimit).catch(error => {
        if (error.code) return null;
        throw error;
      });
      const mime = bytes && imageType(bytes);
      if (mime) loaded.set(path, 'data:' + mime + ';base64,' + bytes.toString('base64'));
      else missing.add(path);
    }
    if (missing.has(path)) continue;
    const src = loaded.get(path);
    size += src.length - Buffer.byteLength(path);
    if (size > pageLimit) throw new Error('The page and embedded images exceed 25 MiB.');
    parts.push(html.slice(cursor, start), src);
    cursor = end;
  }
  if (size > pageLimit) throw new Error('The page exceeds 25 MiB.');
  parts.push(html.slice(cursor));
  return { html: parts.join(''), missing: [...missing] };
}
