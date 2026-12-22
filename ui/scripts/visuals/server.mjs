// Stdio MCP tools for an individual Atelier conversation. Only the native launcher
// supplies the store, conversation identity and effective permission mode.
import { createHash, randomUUID } from 'node:crypto';
import { lstat, mkdir, rename, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import {
  HTML_RENDER_COLUMN_WIDTH, HTML_RENDER_LAYOUT_GUIDE, HTML_RENDER_MAX_HEIGHT, HTML_RENDER_MIN_HEIGHT,
  HTML_RENDER_MAX_TITLE_LENGTH, HTML_RENDER_MEASURE_WIDTHS, HTML_RENDER_THEME_GUIDE, clampHtmlRenderHeight,
  htmlRenderTheme, htmlRenderThemeFragment, HTML_RENDER_MEASURE_FONTS,
} from '../../src/t3/base/shared/htmlRender.ts';
import { T3_CODE_DARK_THEME_COLORS, T3_CODE_LIGHT_THEME_COLORS } from '../../src/t3/base/shared/themePalettes.ts';
import { preparePage } from './page.mjs';
import { inspectPage } from './inspect.mjs';

const [, , directory, sessionId, access] = process.argv;
const fullAccess = access === 'full';
const source = {
  html: { type: 'string', minLength: 1, maxLength: 512000, description: 'Self-contained inline HTML with inline CSS and scripts.' },
  path: { type: 'string', description: 'Absolute .html file path, full access only.' },
};
const rules = 'Pass exactly one of html or path. The sandbox has no network. Use inline SVG, CSS and JavaScript. ' +
  (fullAccess ? 'Local images at absolute paths are embedded.' : 'Use inline html and data URLs for images in this chat.');
const annotations = { readOnlyHint: true, destructiveHint: false, openWorldHint: false };
const tools = [
  {
    name: 'html_preview', title: 'Preview HTML',
    description: 'Check a chart or other visual before html_render. Returns the PNG, contentHeight and console messages. ' + rules,
    annotations: { ...annotations, idempotentHint: true },
    inputSchema: { type: 'object', additionalProperties: false, properties: {
      ...source, width: { type: 'integer', description: 'CSS pixels, 240 to 1600. Default 728. Try 390 for phones.' },
      appearance: { type: 'string', enum: ['dark', 'light'], default: 'dark' },
    } },
  },
  {
    name: 'html_render', title: 'Render HTML',
    description: ['Show a finished interactive chart, diagram, mockup or other visual inline in this chat, above your final reply.',
      rules, HTML_RENDER_LAYOUT_GUIDE, HTML_RENDER_THEME_GUIDE].join(' '),
    annotations: { ...annotations, idempotentHint: false },
    inputSchema: { type: 'object', required: ['title', 'height'], additionalProperties: false, properties: {
      ...source, title: { type: 'string', minLength: 1, maxLength: HTML_RENDER_MAX_TITLE_LENGTH },
      height: { type: 'integer', description: 'Use contentHeight from html_preview, ' + HTML_RENDER_MIN_HEIGHT + ' to ' + HTML_RENDER_MAX_HEIGHT + ' CSS pixels.' },
    } },
  },
];

const text = data => ({ type: 'text', text: JSON.stringify(data) });
async function call({ name, arguments: args }, signal) {
  const tool = tools.find(t => t.name === name);
  if (!tool || !args || Object.keys(args).some(key => !Object.hasOwn(tool.inputSchema.properties, key))) {
    throw new Error('Invalid visual tool or arguments.');
  }
  const { appearance = 'dark', width = HTML_RENDER_COLUMN_WIDTH, title, height } = args;
  if (!['light', 'dark'].includes(appearance) || !Number.isInteger(width)) throw new Error('Invalid width or appearance.');
  if (name === 'html_render' && (typeof title !== 'string' || !title.trim() || title.length > HTML_RENDER_MAX_TITLE_LENGTH || !Number.isInteger(height))) {
    throw new Error('Provide a title up to 200 characters and a height in CSS pixels.');
  }
  const { html, missing } = await preparePage(args, fullAccess);
  const theme = htmlRenderTheme(appearance === 'light' ? T3_CODE_LIGHT_THEME_COLORS : T3_CODE_DARK_THEME_COLORS, appearance, HTML_RENDER_MEASURE_FONTS);
  const page = { html, fragment: htmlRenderThemeFragment(theme), appearance };
  if (name === 'html_preview') {
    const { png, ...preview } = await inspectPage({ ...page, width: Math.min(1600, Math.max(240, width)) }, signal);
    if (missing.length) preview.missingImages = missing;
    // Codex prefers structuredContent when it exists and would drop the PNG.
    return { content: [text(preview), { type: 'image', data: png, mimeType: 'image/png' }] };
  }
  if (missing.length) throw new Error('Missing local images: ' + missing.join(', '));
  // As in T3, premeasurement is optional. The live frame reports subsequent size changes.
  const heights = await inspectPage({ ...page, widths: HTML_RENDER_MEASURE_WIDTHS }, signal).catch(() => undefined);
  signal.throwIfAborted();
  const digest = createHash('sha256').update(sessionId).update('\0').update(html).digest('hex').slice(0, 32);
  // A UUID-sized content ID survives the ordinary session secret filter.
  const attachmentId = 'html-' + digest;
  await mkdir(directory, { mode: 0o700, recursive: true });
  if (!(await lstat(directory)).isDirectory()) throw new Error('Visual storage is unavailable.');
  const temporary = join(directory, '.' + randomUUID());
  try {
    await writeFile(temporary, html, { mode: 0o600, flag: 'wx', signal });
    await rename(temporary, join(directory, attachmentId + '.html'));
  } finally { await rm(temporary, { force: true }); }
  const result = {
    htmlRender: { attachmentId, title: title.trim(), height: clampHtmlRenderHeight(height), heights },
    message: 'Shown above your reply. No link is needed. Reply only with what the visual does not already say.',
  };
  return { content: [text(result)], structuredContent: result };
}

const versions = ['2025-11-25', '2025-06-18', '2025-03-26', '2024-11-05'];
const pending = new Map();
const send = response => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...response }) + '\n');
async function handle({ id, method, params }) {
  if (method === 'notifications/cancelled') pending.get(params?.requestId)?.abort();
  if (id == null) return;
  if (method === 'initialize') return send({ id, result: {
    protocolVersion: versions.includes(params?.protocolVersion) ? params.protocolVersion : versions[0],
    capabilities: { tools: {} },
    serverInfo: { name: 'atelier_visuals', version: '1.0.0' },
  } });
  if (method === 'ping') return send({ id, result: {} });
  if (method === 'tools/list') return send({ id, result: { tools } });
  if (method !== 'tools/call') return send({ id, error: { code: -32601, message: 'Unknown method' } });
  const controller = new AbortController();
  pending.set(id, controller);
  try {
    const result = await call(params, controller.signal);
    if (!controller.signal.aborted) send({ id, result });
  } catch (error) {
    if (!controller.signal.aborted) send({ id, result: { isError: true, content: [{ type: 'text', text: error.message }] } });
  } finally { pending.delete(id); }
}
const input = createInterface({ input: process.stdin });
input.on('line', line => {
  try { void handle(JSON.parse(line) ?? {}); }
  catch { send({ id: null, error: { code: -32700, message: 'Invalid JSON' } }); }
});
input.on('close', () => { for (const job of pending.values()) job.abort(); });
