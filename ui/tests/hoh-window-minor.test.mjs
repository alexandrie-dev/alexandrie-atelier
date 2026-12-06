import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const root = new URL('../', import.meta.url);

test('the permissions chip reports current and next mode for a running turn', async () => {
  const view = await readFile(new URL('src/t3/base/web/components/ChatView.tsx', root), 'utf8');
  const footer = await readFile(new URL('src/t3/base/web/components/chat/ComposerFooterControls.tsx', root), 'utf8');
  const bar = await readFile(new URL('src/t3/base/web/components/chat/ComposerControlsBar.tsx', root), 'utf8');
  assert.match(view, /currentRuntimeMode=\{activeRunningTurnId \? activeThread\?\.runtimeMode : undefined\}/);
  assert.match(footer, /currentPlanActive \? "Plan" : currentModeOption.label/);
  assert.match(footer, /planActive \? "Plan" : runtimeModeOption.label/);
  assert.match(footer, /Current: \$\{currentLabel\} · Next: \$\{nextLabel\}/);
  assert.match(footer, /planAvailable \? \(\s*<MenuCheckboxItem checked=\{props\.planActive \?\? false\} onCheckedChange=\{props\.onPlanToggle\}>\s*<T>Plan mode<\/T>/);
  assert.match(bar, /matchesDefault: false/);
  assert.doesNotMatch(view, /<ComposerContextPermissions/);
});

test('composer command drawers override glass opacity to an opaque surface', async () => {
  const css = await readFile(new URL('src/t3-entry/brand.css', root), 'utf8');
  assert.match(css, /\[data-composer-command-drawer="true"\]\s*\{[^}]*--glass-opacity:\s*100%/s);
});

test('T3 asset contract admits only its server paths and process-local blob previews', async () => {
  const [patch, manifestText, map] = await Promise.all([
    readFile(new URL('src/t3/base-patches/contracts/assets.ts.patch', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  assert.match(patch, /blob:\[\^\\s\]\+/);
  assert.doesNotMatch(patch, /https\?:/);
  assert(JSON.parse(manifestText).base.patched['contracts/assets.ts']);
  assert.match(map, /contracts\/assets\.ts\.patch[^\n]*Blob URL/);
});

test('assistant data images are blocked and T3 image URL history is bounded', async () => {
  const [imagePatch, imageSource, assetPatch, assetSource, manifestText, map] = await Promise.all([
    readFile(new URL('src/t3/base-patches/client-runtime/markdownImages.ts.patch', root), 'utf8'),
    readFile(new URL('src/t3/base/client-runtime/markdownImages.ts', root), 'utf8'),
    readFile(new URL('src/t3/base-patches/client-runtime/state/assets.ts.patch', root), 'utf8'),
    readFile(new URL('src/t3/base/client-runtime/state/assets.ts', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  assert.match(imagePatch, /-const DIRECT_IMAGE_SOURCE_PATTERN = \/\^\(\?:https\?:\|data:/);
  assert.match(imageSource, /DIRECT_IMAGE_SOURCE_PATTERN = \/\^\(\?:https\?:\|blob:/);
  assert.doesNotMatch(imageSource, /DIRECT_IMAGE_SOURCE_PATTERN = [^\n]*data:/);
  assert.match(assetPatch, /ASSET_REVISION_HISTORY_MAX = 512/);
  assert.match(assetSource, /while \(map\.size > ASSET_REVISION_HISTORY_MAX\)/);
  const patched = JSON.parse(manifestText).base.patched;
  assert(patched['client-runtime/markdownImages.ts']);
  assert.match(map, /markdownImages\.ts\.patch[^\n]*data URI/);
});

test('thread details card stays visible (CEO: it becomes the HOH-43 stats panel)', async () => {
  const [features, homeCss, quickView] = await Promise.all([
    readFile(new URL('src/t3-entry/features.ts', root), 'utf8'),
    readFile(new URL('src/t3-entry/hoh-screens/home.css', root), 'utf8'),
    readFile(new URL('src/t3-entry/hoh-screens/QuickViewDialog.tsx', root), 'utf8'),
  ]);
  assert.doesNotMatch(features, /\[data-thread-details-card\]/);
  assert.doesNotMatch(homeCss, /\[data-thread-details-card\][^{]*\{[^}]*display:\s*none/s);
  assert.match(quickView, /data-side-chat-pane/);
  assert.match(quickView, /<ChatView/);
});

test('ThreadDetails does not add a second inset to the T3 conversation axis', async () => {
  const css = await readFile(new URL('src/t3-entry/brand.css', root), 'utf8');
  assert.doesNotMatch(css, /\[data-thread-details-panel="inline"\][^{]*\{[^}]*--chat-lane-inset-(?:start|end)/s);
});

test('a replaced work group restores the user message of the same turn', async () => {
  const { resolveTimelineRestoreAnchor } = await import('../src/t3/base/web/components/chat/useTimelinePositionRestore.ts');
  const position = { rowId: 'old-work', fallbackRowId: 'same-turn', offsetWithinRow: 83, atEnd: false };
  const before = [
    { id: 'previous-turn', kind: 'message' },
    { id: 'same-turn', kind: 'message' },
    { id: 'old-work', kind: 'work' },
  ];
  const after = [...before.slice(0, 2), { id: 'new-work', kind: 'work' }];
  assert.deepEqual(resolveTimelineRestoreAnchor(before, position), { index: 2, rowId: 'old-work', offset: 83 });
  assert.deepEqual(resolveTimelineRestoreAnchor(after, position), { index: 1, rowId: 'same-turn', offset: 0 });
  assert.deepEqual(resolveTimelineRestoreAnchor(after.slice(0, 1), position), { index: 0, rowId: 'previous-turn', offset: 0 });
});

test('area 04 clipboard and adjacent audit fixes retain their reviewable contracts', async () => {
  const [toolbar, csv, table, code, copyHook, image, edit, search, manifestText] = await Promise.all([
    readFile(new URL('src/t3/base/web/components/chat/AssistantSelectionToolbar.tsx', root), 'utf8'),
    readFile(new URL('src/t3/base/web/markdown-clipboard.ts', root), 'utf8'),
    readFile(new URL('src/t3/base/web/components/chat/MarkdownTable.tsx', root), 'utf8'),
    readFile(new URL('src/t3/base/web/components/chat/MarkdownCodeBlock.tsx', root), 'utf8'),
    readFile(new URL('src/t3/base/web/hooks/useCopyToClipboard.ts', root), 'utf8'),
    readFile(new URL('src/t3-entry/RemoteMarkdownImage.tsx', root), 'utf8'),
    readFile(new URL('src/t3-entry/hoh-screens/EditUserMessageAction.tsx', root), 'utf8'),
    readFile(new URL('src/hoh-host/thread-search.ts', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
  ]);
  assert.match(toolbar, /kind: "cross-response"/);
  assert.match(toolbar, /Select text within one response to cite/);
  assert.match(csv, /return \/\[",\\r\\n\]\/\.test\(value\)/);
  assert.match(csv, /replaceAll\('"', '""'\)/);
  assert.doesNotMatch(csv, /replace\(\/\\s\+\/g, " "\)\.trim\(\)/);
  assert.match(table, /role="status"[\s\S]*Copy failed\. Try again\./);
  assert.match(code, /still being written; copying gets the current partial text/);
  assert.match(code, /Copied current partial code/);
  assert.match(code, /role="status"[\s\S]*Copy failed\. Try again\./);
  assert.match(copyHook, /writeTextToClipboard[\s\S]*setIsCopied\(true\)/);
  assert.match(image, /const loadedImages = new Map<string, Blob>\(\)/);
  assert.match(image, /loadedImages\.set\(url, image\)/);
  assert.match(image, /cachedBytes <= MAX_CACHED_IMAGE_BYTES/);
  assert.match(image, /return \(\) => URL\.revokeObjectURL\(objectUrl\)/);
  assert.match(edit, /Wait for the current turn to finish or stop it/);
  assert.match(search, /input\.query\.trim\(\) : ''/);
  const patched = JSON.parse(manifestText).base.patched;
  for (const file of [
    'web/components/chat/MarkdownCodeBlock.tsx',
    'web/components/chat/MarkdownTable.tsx',
    'web/components/chat/AssistantSelectionToolbar.tsx',
    'web/markdown-clipboard.ts',
    'web/hooks/useCopyToClipboard.ts',
  ]) assert(patched[file], `${file} must remain represented by the T3 patch manifest`);
});

test('Agent and Task inspector output uses T3 Markdown without an inner raw-output scroller', async () => {
  const [patch, manifestText, map, css] = await Promise.all([
    readFile(new URL('src/t3/base-patches/web/components/chat/V2ItemInspector.tsx.patch', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
    readFile(new URL('src/t3-entry/brand.css', root), 'utf8'),
  ]);
  assert.match(patch, /\^\(agent\|task\)\$/i);
  assert.match(patch, /<ChatMarkdown/);
  assert.match(patch, /data-hoh-agent-markdown/);
  assert(JSON.parse(manifestText).base.patched['web/components/chat/V2ItemInspector.tsx']);
  assert.match(map, /V2ItemInspector\.tsx\.patch[^\n]*Markdown\/code renderer/);
  assert.match(css, /\[data-hoh-agent-markdown\][^{]*\{[^}]*scroll-margin-bottom:\s*10rem/s);
});

test('HoH home identity keeps empty-home product copy stable while workspace discovery settles', async () => {
  const [patch, source, manifestText, map] = await Promise.all([
    readFile(new URL('src/t3/base-patches/web/components/chat/DraftHeroHeadline.tsx.patch', root), 'utf8'),
    readFile(new URL('src/t3/base/web/components/chat/DraftHeroHeadline.tsx', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  assert.match(patch, /activeProject\?\.id === "hoh-project"/);
  assert.match(source, /activeProject\?\.id === "hoh-project"/);
  assert.match(patch, /What should we build in HoH\?/);
  assert.match(source, /What should we build in HoH\?/);
  assert(JSON.parse(manifestText).base.patched['web/components/chat/DraftHeroHeadline.tsx']);
  assert.match(map, /DraftHeroHeadline\.tsx\.patch[^\n]*постоянным id/);
});

test('the timeline minimap strips that look like an equals sign are hidden', async () => {
  const features = await readFile(new URL('src/t3-entry/features.ts', root), 'utf8');
  assert.match(features, /['"]\[data-testid="timeline-minimap"\]['"]/);
});

test('Recent chats omits T3 draft rows until a sent thread exists', async () => {
  const features = await readFile(new URL('src/t3-entry/features.ts', root), 'utf8');
  assert.match(features, /components\/sidebar\/SidebarDraftBlock\.tsx['"]:\s*\[['"]SidebarDraftBlock['"]\]/);
  const vite = await readFile(new URL('src/t3-entry/vite.ts', root), 'utf8');
  assert.match(vite, /latestUserMessageAt != null/);
});

test('Claude provider settings disclose that channel plugins are disabled without a toggle', async () => {
  const [vite, map] = await Promise.all([
    readFile(new URL('src/t3-entry/vite.ts', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  assert.match(vite, />Channel plugins are disabled in the window<\/p>/);
  assert.doesNotMatch(vite, /Channel plugins are disabled in the window[\s\S]{0,200}(?:Switch|Toggle)/);
  assert.match(map, /Channel plugins are disabled in the window/);
});

test('paperclip sends selected files through the shared T3 attachment intake', async () => {
  const [composer, stripSource, manifestText, map] = await Promise.all([
    readFile(new URL('src/t3/base/web/components/chat/ChatComposer.tsx', root), 'utf8'),
    readFile(new URL('src/t3/base/web/components/chat/ComposerAttachmentStrip.tsx', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  assert.match(composer, /supportsAttachmentUploads/);
  const picker = stripSource.match(/<input\s+ref=\{inputRef\}\s+type="file"[\s\S]*?\/>/)?.[0];
  assert.ok(picker);
  assert.match(picker, /\bmultiple\b/);
  assert.doesNotMatch(picker, /\baccept=/);
  assert.match(picker, /addComposerAttachments\(files\)/);
  assert.match(stripSource, /aria-label=\{gt\("Attach files"\)\}/);
  const patched = JSON.parse(manifestText).base.patched;
  assert(patched['web/components/chat/ChatComposer.tsx']);
  assert.match(map, /ComposerAttachmentStrip\.tsx[^\n]*addComposerAttachments/);
});

test('Atelier skill instructions use an addressed provider catalog entry', async () => {
  const [inlinePatch, editorPatch, dialog, host, manifestText, map] = await Promise.all([
    readFile(new URL('src/t3/base-patches/web/components/chat/SkillInlineText.tsx.patch', root), 'utf8'),
    readFile(new URL('src/t3/base-patches/web/components/ComposerPromptEditorTiptap.tsx.patch', root), 'utf8'),
    readFile(new URL('src/t3-entry/SkillInstructionsDialog.tsx', root), 'utf8'),
    readFile(new URL('src/hoh-host/host.ts', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  assert.match(inlinePatch, /skillViewAction\(threadRef.environmentId, skill\?\.path/);
  assert.match(editorPatch, /skillViewAction\(/);
  assert.match(dialog, /if \(environmentId !== HOH_ENVIRONMENT_ID\) return \(\) => openFile\(path\);\s*if \(!skillPreviewRequest\(path\)\) return undefined;/);
  assert.match(host, /const request = skillPreviewRequest\(route\);[\s\S]*?if \(!request\) throw[\s\S]*?engine.request\('hoh\/executor\/skill\/read', request\)/);
  const patched = JSON.parse(manifestText).base.patched;
  assert(patched['web/components/chat/SkillInlineText.tsx']);
  assert(patched['web/components/ComposerPromptEditorTiptap.tsx']);
  assert.match(map, /SkillInlineText\.tsx\.patch[^\n]*View instructions/);
});

test('T3 materializes durable stopped-run provenance into old turn fold labels', async () => {
  const [patch, source, manifestText, map] = await Promise.all([
    readFile(new URL('src/t3/base-patches/web/components/chat/MessagesTimeline.logic.ts.patch', root), 'utf8'),
    readFile(new URL('src/t3/base/web/components/chat/MessagesTimeline.logic.ts', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  for (const text of [patch, source]) {
    assert.match(text, /const isInterruptedTurn =/);
    assert.match(text, /interruptedRunIds\.has\(runId\)/);
    assert.match(text, /const label = isInterruptedTurn/);
  }
  assert.doesNotMatch(source, /input\.unfoldedRunIds\.has\(runId\) \|\|\s*interruptedRunIds\.has\(runId\)/);
  assert(JSON.parse(manifestText).base.patched['web/components/chat/MessagesTimeline.logic.ts']);
  assert.match(map, /MessagesTimeline\.logic\.ts\.patch[^\n]*You stopped/);
});
