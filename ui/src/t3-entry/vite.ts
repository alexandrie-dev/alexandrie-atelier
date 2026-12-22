// Сборка входа T3 (HOH-40): `vite build --mode t3` собирает веб-клиент T3 (src/t3/base, u2) с хостом HoH
// (src/hoh-host, u3) в ту же папку dist, что и прежняя оболочка, но своими псевдонимами и в dist/t3-assets.
// Страница T3 становится dist/index.html (вход окна по умолчанию); прежняя оболочка остаётся как dist/legacy.html
// (её копию пишет `legacyCopy` в основной сборке; окно открывает её при HOH_WINDOW_SHELL=legacy).
// Файлы T3 не правятся: скрытые страницы и пункты настроек выключаются здесь, при сборке (features.ts).
import { existsSync, readFileSync } from 'node:fs';
import { basename, resolve } from 'node:path';
import type { Plugin, UserConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import cobaltFile from '../../../themes/glass-cobalt.json';
import mintGlassFile from '../../../themes/mint-glass.json';
import { HOH_THEME_COLORS, MIDNIGHT_PRISM_COLORS } from './hoh-theme';
import { HIDDEN_COMPONENTS, HIDDEN_PALETTE_ITEMS, HIDDEN_ROUTES, VISIBLE_PROVIDER_DRIVERS, VISIBLE_SETTINGS, VISIBLE_SETTINGS_ITEMS } from './features';
import { deferRouterScrollStorage } from './router-scroll';
import { disableManagedCodexInstaller, welcomeProjectSuggestions, welcomeProviderActions as applyWelcomeProviderActions } from './provider-onboarding-overlay';
import { localSettingsSaveFailureOverlay } from './local-settings-save-overlay';
import { codexSetupLogicOverlay, codexSetupSectionOverlay } from './codex-setup-auth';

const UI = resolve(import.meta.dirname, '../..');
export const T3_BASE = resolve(UI, 'src/t3/base');
const T3_WEB = resolve(T3_BASE, 'web');
const HOST = resolve(UI, 'src/hoh-host');
const COMPOSER_STOP_IMPORT = `import { composerSendGeneration } from ${JSON.stringify(resolve(import.meta.dirname, 'composer-stop.ts'))};\n`
  + `import { HOH_ENVIRONMENT_ID, KIMI_INSTANCE_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`;
const HOST_STUB = resolve(import.meta.dirname, 'host-stub.ts');
const WALLPAPER_SETTING = resolve(UI, 'src/t3-entry/hoh-screens/WallpaperSetting.tsx');
const PROJECT_GROUPING_SETTING = resolve(UI, 'src/t3-entry/hoh-screens/ProjectGroupingSetting.tsx');
const WHISPER_SPEECH_HOOK = resolve(import.meta.dirname, 'hoh-screens/whisper/useComposerSpeechInput.ts');
const HOST_MODULE = '\0hoh-host';
// This address is answered by the in-page HoH adapter. No socket is opened.
const HOH_HTTP_URL = 'http://hoh.local';
export const T3_PAGE = 't3.html';
export const T3_ASSETS = 't3-assets';

/** Псевдонимы основы T3: их пишет scripts/t3-sync.py (u2) в src/t3/base/aliases.json, пути — от ui/. */
function t3Aliases() {
  const table: Record<string, string> = JSON.parse(readFileSync(resolve(T3_BASE, 'aliases.json'), 'utf8'));
  // The local theme importer uses the window's pinned JSONC parser.
  delete table['jsonc-parser'];
  return Object.entries(table).map(([name, target]) => name === '~'
    ? { find: /^~\//, replacement: resolve(UI, target) + '/' }
    : { find: new RegExp('^' + name.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&') + '$'), replacement: resolve(UI, target) });
}

/** id маршрута TanStack из имени файла маршрута: `_chat.settings.voice` → `/_chat/settings/voice`. */
export function routeId(file: string): string {
  return '/' + file.split('.').join('/');
}

/** Маршрут вместо скрытой страницы: тот же id, сразу уводит; код страницы в сборку не попадает. */
export function hiddenRouteModule(file: string, to: string): string {
  return `import { createFileRoute, redirect } from "@tanstack/react-router";\n`
    + `export const Route = createFileRoute(${JSON.stringify(routeId(file))})({\n`
    + `  beforeLoad: () => { throw redirect({ to: ${JSON.stringify(to)}, replace: true }); },\n});\n`;
}

/** Settings navigation and search both read the same allowlist. */
export function settingsNavFilter(code: string): string {
  const declaration = 'export const HOH_SETTINGS_PATHS: ReadonlySet<SettingsPath> = new Set<SettingsPath>(';
  const from = code.indexOf(declaration);
  const end = '\n]);';
  const to = code.indexOf(end, from);
  if (from < 0 || to < 0) throw new Error('settingsSearch.ts: missing HoH settings paths');
  const items = `const HOH_SETTINGS_ITEMS: Readonly<Record<string, readonly string[]>> = ${JSON.stringify(VISIBLE_SETTINGS_ITEMS)};\n`;
  return anchorPatch('settingsSearch.ts', code, [
    [code.slice(from, to + end.length), declaration + JSON.stringify(VISIBLE_SETTINGS) + ');'],
    ['      HOH_SETTINGS_PATHS.has(item.to) &&', '      HOH_SETTINGS_PATHS.has(item.to) &&\n      (HOH_SETTINGS_ITEMS[item.to]?.includes(item.id) ?? true) &&'],
    ['msg("name icon emoji image checkout remove delete")', 'msg("name pin archive folder checkout remove delete")'],
    ['"/settings/maintenance": msg("Maintenance")', '"/settings/maintenance": msg("Storage")'],
    ['title: msg("Suggest next prompt"),\n    to: "/settings/labs",', 'title: msg("Suggest next prompt"),\n    to: "/settings/chat",'],
    ['msg("beta tab autocomplete predict next message claude codex ghost text")', 'msg("tab autocomplete predict next message codex")'],
  ], items);
}

function settingsRouteTree(code: string): string {
  const declaration = 'const ChatSettingsRouteChildren = {\n';
  const end = '} as ChatSettingsRouteChildren';
  const from = code.indexOf(declaration);
  const to = code.indexOf(end, from);
  if (from < 0 || to < 0) throw new Error('routeTree.gen.ts: missing settings routes');
  const current = code.slice(from, to);
  const settings = [...VISIBLE_SETTINGS];
  if (settings.includes('/settings/about')) settings.push('/settings/open-source-licenses');
  const missing = settings.map(path => {
    const words = path.slice('/settings/'.length).split('-');
    return 'ChatSettings' + words.map(word => word.charAt(0).toUpperCase() + word.slice(1)).join('') + 'Route';
  }).filter(route => !current.includes(`  ${route}:`));
  for (const route of missing) {
    if (!code.includes(`const ${route} =`)) throw new Error(`routeTree.gen.ts: missing ${route}`);
  }
  return anchorPatch('routeTree.gen.ts', code, [[
    current + end,
    current + missing.map(route => `  ${route}: ${route},\n`).join('') + end,
  ]]);
}

const PROVIDER_ANCHORS = [
  ['useRelativeTimeState(lastCheckedAt)', 'useRelativeTimeState(completedCheckTime(lastCheckedAt))'],
  ['    <SettingsPageContainer className="@container/providers gap-8">\n      <ProviderSettingsPanelContent', '    <SettingsPageContainer className="@container/providers gap-8">\n      <p className="text-muted-foreground px-1 text-sm">Channel plugins are disabled in the window</p>\n      <ProviderSettingsPanelContent'],
  ['const visibleProviderSettings = PROVIDER_SETTINGS.filter(', 'const visibleProviderSettings = PROVIDER_SETTINGS.filter((entry) => HOH_PROVIDER_DRIVERS.includes(entry.provider)).filter('],
  ['const canAddProvider =\n', 'const canAddProvider = false &&\n'],
  ['    const driver = instance.driver;\n    const list = instancesByDriver.get(driver)', '    const driver = instance.driver;\n    if (!HOH_PROVIDER_DRIVERS.includes(driver)) continue;\n    const list = instancesByDriver.get(driver)'],
  ['    const isDirty = explicitInstance !== undefined;', '    const isDirty = Boolean(explicitInstance?.displayName || explicitInstance?.accentColor);'],
  // Настройки, которых движок не исполняет (путь к claude, свои аргументы, «Usage providers», проверка состояния, сжатие): не рисуются.
  ['<UsageProviderSettings\n', '<HohNone\n'],
  ['      <SettingsSection title={gt("Advanced")}>', '      {false ? <SettingsSection title={gt("Advanced")}>'],
  ['        <CompactIdleThreadsRow />\n      </SettingsSection>\n', '        <CompactIdleThreadsRow />\n      </SettingsSection> : null}\n'],
] as const;

/** Makes the archive's existing delete action real and always confirms the selected title first. */
function archivedThreadDeleteOverlay(source: string): string {
  return anchorPatch('ArchivedThreadsPanel.tsx', source, [
    ['label: msg("Delete · Coming Soon")', 'label: msg("Delete")'],
    ['threadLabel: msg("Delete {title} · Coming Soon")', 'threadLabel: msg("Delete {title}")'],
    ['  const searchableSetting = useSearchableSetting();', '  const searchableSetting = useSearchableSetting();\n  const router = useRouter();'],
    ['import { useRef, useState } from "react";', 'import { useRef, useState } from "react";\nimport { useRouter } from "@tanstack/react-router";\nimport { buildThreadRouteParams } from "../../threadRoutes";'],
    ['const { unarchiveThread, confirmAndDeleteThread } = useThreadActions();', 'const { unarchiveThread, deleteThread } = useThreadActions();'],
    [`    if (action === "delete") {
      toastManager.add({ title: "Coming Soon" });
      return;
    }`, `    if (action === "delete") {
      const confirmed = await settlePromise(() => readLocalApi()?.dialogs.confirm(
        [m(msg('Delete chat "{title}"?', { title: thread.title })), m(msg("This moves the chat to the trash."))].join("\\n"),
        { variant: "destructive" },
      ));
      if (confirmed._tag === "Failure" || confirmed.value !== true) return;
    }`],
    ['        : confirmAndDeleteThread(target, thread.title)', '        : deleteThread(target)'],
    ['                : (archiveError ?? gt("Archived chats will appear here."))', '                : archiveError\n                  ? <span className="grid justify-items-start gap-2">{archiveError}<Button type="button" variant="outline" size="sm" onClick={refreshArchivedThreads}>{gt("Retry")}</Button></span>\n                  : gt("Archived chats will appear here.")'],
    ['                    <div className="flex shrink-0 items-center gap-2">\n                      {ARCHIVE_ACTIONS.map', '                    <div className="flex shrink-0 items-center gap-2">\n                      <Button type="button" variant="outline" size="sm" aria-label={m(msg("Open archived chat {title}"), { title: thread.title })} onClick={() => void router.navigate({ to: "/$environmentId/$threadId", params: buildThreadRouteParams(scopeThreadRef(thread.environmentId, thread.id)) })}>{gt("Open")}</Button>\n                      {ARCHIVE_ACTIONS.map'],
    ['                      ))}\n                    </div>\n                  }', '                      ))}\n                      <QuarantineDamagedChatButton threadId={thread.id} title={thread.title} />\n                    </div>\n                  }'],
    ['    </SettingsPageContainer>', '      <TrashThreadsSection />\n    </SettingsPageContainer>'],
  ], `import { TrashThreadsSection, QuarantineDamagedChatButton } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/TrashThreadsSection.tsx'))};\n`);
}

/** Offers byte-preserving quarantine after ordinary delete rejects a damaged journal. */
function damagedThreadQuarantineOverlay(source: string): string {
  return anchorPatch('useThreadActionMenu.ts', source, [[
    `          if (deleted._tag === "Failure" && !isAtomCommandInterrupted(deleted) && readThreadShell(threadRef) !== null)
            failureToast(m(msg("Failed to delete chat")), squashAtomCommandFailure(deleted));`,
    `          if (deleted._tag === "Failure" && !isAtomCommandInterrupted(deleted) && readThreadShell(threadRef) !== null) {
            const host = (globalThis as typeof globalThis & { __HOH_HOME__?: {
              isDamagedChat(id: string): boolean;
              quarantineChat(id: string, title: string): Promise<void>;
            } }).__HOH_HOME__;
            if (host?.isDamagedChat(thread.id)) {
              const confirmed = await settlePromise(() => api.dialogs.confirm(
                \`Move damaged chat “\${thread.title}” to recoverable trash? Its original journal bytes will be kept.\`,
                { variant: "destructive" },
              ));
              if (confirmed._tag === "Success" && confirmed.value === true) {
                try {
                  await host.quarantineChat(thread.id, thread.title);
                  toastManager.add({
                    type: "success",
                    title: m(msg("Damaged chat moved to recoverable trash")),
                    description: m(msg("The original journal bytes were kept.")),
                  });
                }
                catch (error) {
                  failureToast(m(msg("Failed to move damaged chat to trash")), error instanceof Error ? error.message : String(error));
                }
                return;
              }
            }
            failureToast(m(msg("Failed to delete chat")), squashAtomCommandFailure(deleted));
          }`,
  ]]);
}

const EXPORT_CHAT_IMPORT = `import { exportChatHistory, canExportChatHistory } from ${JSON.stringify(resolve(UI, 'src/t3-entry/chat-export.ts'))};\n`;

function threadExportOverlay(source: string): string {
  return anchorPatch('useThreadActionMenu.ts', source, [
    ['      const items = buildThreadActionMenuItems({', '      const items = buildThreadActionMenuItems({\n        canExport: canExportChatHistory(threadRef.environmentId),'],
    ['        case "archive": {', `        case "export-thread":
          if (canExportChatHistory(threadRef.environmentId)) void exportChatHistory(threadRef.threadId);
          return;
        case "archive": {`],
  ], EXPORT_CHAT_IMPORT);
}

function sidebarExportOverlay(source: string): string {
  return anchorPatch('Sidebar.tsx', source, [
    ['            buildThreadActionMenuItems({', '            buildThreadActionMenuItems({\n              canExport: canExportChatHistory(threadRef.environmentId),'],
    ['          case "archive": {', `          case "export-thread":
            if (canExportChatHistory(threadRef.environmentId)) void exportChatHistory(threadRef.threadId);
            return;
          case "archive": {`],
  ], EXPORT_CHAT_IMPORT);
}

function threadActionMenuArchiveExportOverlay(source: string): string {
  return anchorPatch('threadActionMenu.logic.ts', source, [
    ['  | "copy-thread-id"\n', '  | "copy-thread-id"\n  | "export-thread"\n'],
    ['    "copy-thread-id",\n', '    "copy-thread-id",\n    "export-thread",\n'],
    ['  readonly canFind?: boolean;', '  readonly canFind?: boolean;\n  readonly canExport?: boolean;'],
    ['label: resolve(msg("Chat", { $context: "copy the thread contents" }))', 'label: resolve(msg("Copy chat link"))'],
    ['    {\n      id: "archive",', '    ...(state.canExport ? [{ id: "export-thread" as const, label: resolve(msg("Export chat")), icon: "download", separatorBefore: true }] : []),\n    {\n      id: "archive",'],
  ]);
}

function threadReferenceLinkLabels(source: string): string {
  return anchorPatch('threadReference.ts', source, [
    ['resolve(msg("Chat copied"))', 'resolve(msg("Chat link copied"))'],
    ['resolve(msg("Failed to copy chat"))', 'resolve(msg("Failed to copy chat link"))'],
  ]);
}

function copyThreadLinkFailureLabels(source: string): string {
  return anchorPatch('copyThreadReference.ts', source, [
    ['Clipboard API is unavailable while copying chat.', 'Clipboard API is unavailable while copying chat link.'],
    ['Failed to copy chat to the clipboard.', 'Failed to copy chat link to the clipboard.'],
  ]);
}
const CARD_ANCHORS = [
  ['    instance.displayName?.trim() || driverOption?.label || String(instance.driver);', '    instance.displayName?.trim() || liveProvider?.displayName || driverOption?.label || String(instance.driver);'],
  ['          <ManagedControl reason={enabled ? undefined : managedDriverReason}>', '          {projectOverride !== undefined ? <ManagedControl reason={enabled ? undefined : managedDriverReason}>'],
  ['          </ManagedControl>\n        </span>', '          </ManagedControl> : null}\n        </span>'],
  // Runtime and environment settings require control of the provider's underlying process.
  ['!driverOption || deriveProviderSettingsFields(driverOption, undefined, m).length > 0 ? (', 'false ? ('],
  ['      <SettingsSection\n        title={gt("Environment")}', '      {false ? <SettingsSection\n        title={gt("Environment")}'],
  ['      </SettingsSection>\n      {environmentId !== undefined && liveProvider?.driver === "acpRegistry" ? (', '      </SettingsSection> : null}\n      {environmentId !== undefined && liveProvider?.driver === "acpRegistry" ? ('],
  ['      {driverOption !== undefined ? (\n        <SettingsSection title={gt("Models")}>', '      {liveProvider?.driver === "pi" && projectOverride ? null : <HohProviderSetup provider={liveProvider} environmentId={environmentId} readOnly={readOnly || (liveProvider?.driver === "pi" && !canWriteSettings)} />}\n      {liveProvider?.availability === "available" ? (\n        <SettingsSection title={gt("Models")}>'],
  ['                Model preferences and custom models are saved on the selected environment and shared\n                across connected devices.', '                Choose which models appear in the model picker and which to mark as favorites.'],
  ['              canManageCustomModels={!readOnly}', '              canManageCustomModels={false}'],
] as const;
function anchorPatch(file: string, code: string, edits: ReadonlyArray<readonly [string, string]>, header = ''): string {
  let out = code;
  for (const [from, to] of edits) {
    if (!out.includes(from)) throw new Error(`${file}: нет «${from.trim()}» — T3 изменился, проверьте features.ts`);
    out = out.replace(from, to);
  }
  return header + out;
}

function commandPalettePicker(code: string): string {
  const picker = resolve(UI, 'src/t3-entry/native-project-picker.ts');
  return anchorPatch('CommandPalette.tsx', code, [
    [
      '  const handleAddProject = async (rawCwd: string) => {\n',
      `  const submittingTypedProject = useRef(false);
  const submitTypedProject = async () => {
    if (!browseEnvironmentId || submittingTypedProject.current) return;
    const typedPath = projectBrowseInput.trim();
    const submitted = getFilesystemBrowsePath(typedPath, browseEnvironmentPlatform);
    if (!submitted.isBrowsing) return;
    submittingTypedProject.current = true;
    setIsAddingProject(true);
    try {
      // Read the query atom for the submitted path. The rendered suggestion list can still
      // reflect the previous input when the user types and immediately clicks Add.
      const lookup = await loadBrowsePath({
        environmentId: browseEnvironmentId,
        input: {
          partialPath: submitted.directoryPath,
          ...(currentProjectCwdForBrowse ? { cwd: currentProjectCwdForBrowse } : {}),
        },
      });
      const folder = lookup._tag !== "Success" ? typedPath
        : hasTrailingPathSeparator(typedPath) ? lookup.value.parentPath
        : filterFilesystemBrowseEntries(lookup.value.entries, submitted.filterQuery).exactEntry?.fullPath ?? typedPath;
      await handleAddProject(folder);
    } finally {
      submittingTypedProject.current = false;
      setIsAddingProject(false);
    }
  };

  const handleAddProject = async (rawCwd: string) => {
`,
    ],
    ['void handleAddProject(resolvedAddProjectPath);', 'void submitTypedProject();'],
    ['void handleAddProject(resolvedAddProjectPath);', 'void submitTypedProject();'],
    [
      `    setAddProjectEnvironmentId(environmentId);
    setAddProjectCloneFlow(null);
    pushPaletteView({
      addonIcon: <FolderPlusIcon className={ADDON_ICON_CLASS} />,
      groups: buildAddProjectSourceGroups(
        environmentId,
        buildPaletteRemoteSourceReadiness(
          browseEnvironmentId === environmentId ? sourceControlDiscovery.data : null,
          messages,
        ),
      ),
    });`,
      `    const sourceGroups = buildAddProjectSourceGroups(
      environmentId,
      buildPaletteRemoteSourceReadiness(
        browseEnvironmentId === environmentId ? sourceControlDiscovery.data : null,
        messages,
      ),
    );
    if (hasOnlyLocalAddProjectSource(sourceGroups)) {
      void startAddProjectBrowse(environmentId);
      return;
    }
    setAddProjectEnvironmentId(environmentId);
    setAddProjectCloneFlow(null);
    pushPaletteView({ addonIcon: <FolderPlusIcon className={ADDON_ICON_CLASS} />, groups: sourceGroups });`,
    ],
    [
      '  const startAddProjectSourceSelection = (environmentId: EnvironmentId): void => {',
      `  const hasOnlyLocalAddProjectSource = (groups: readonly CommandPaletteGroup[]) => {
    const available = filterCommandPaletteGroups({
      activeGroups: groups,
      query: "",
      isInSubmenu: true,
      projectSearchItems: [],
      threadSearchItems: [],
    }, messages).flatMap((group) => group.items).filter((item) => !item.disabled);
    return available.length === 1 && available[0]?.value.endsWith(":local");
  };
  const startAddProjectSourceSelection = (environmentId: EnvironmentId): void => {`,
    ],
    [
      '  const openNewProjectFlow = () => {',
      `  const openedLocalFolder = useRef(false);
  useEffect(() => {
    if (openedLocalFolder.current || currentView?.groups[0]?.value !== ADD_PROJECT_ENTRY_GROUP
      || addProjectEntry.kind !== "choose-source" || !hasOnlyLocalAddProjectSource(addProjectEntryGroups())) return;
    openedLocalFolder.current = true;
    void startAddProjectBrowse(addProjectEntry.environmentId);
  }, [currentView, addProjectEntry, addProjectEntryGroups, hasOnlyLocalAddProjectSource, startAddProjectBrowse]);

  const openNewProjectFlow = () => {`,
    ],
    ['  const canOpenProjectFromFileManager =\n', '  const pickNativeFolder = nativeProjectPicker(browseEnvironmentId);\n  const useNativePickerShortcut = pickNativeFolder !== undefined && useMetaForMod;\n  const canOpenProjectFromFileManager =\n'],
    ['    window.desktopBridge !== undefined;', '    (window.desktopBridge !== undefined || pickNativeFolder !== undefined);'],
    [
      '    const command = resolveShortcutCommand(event, keybindings, {',
      `    if (useNativePickerShortcut && canOpenProjectFromFileManager && isPrimaryModifierPressed(event) &&
        !event.altKey && !event.shiftKey && !event.nativeEvent.isComposing &&
        event.key.toLowerCase() === "o") {
      (event as typeof event & { preventBaseUIHandler?: () => void }).preventBaseUIHandler?.();
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) void handleOpenProjectFromFileManager();
      return;
    }

    const command = resolveShortcutCommand(event, keybindings, {`,
    ],
    [
      '      pickedPath = await api.dialogs.pickFolder(\n        Object.keys(pickerOptions).length > 0 ? pickerOptions : undefined,\n      );',
      '      pickedPath = pickNativeFolder\n        ? await pickNativeFolder()\n        : await api.dialogs.pickFolder(\n            Object.keys(pickerOptions).length > 0 ? pickerOptions : undefined,\n          );',
    ],
    ['      disabled={isPickingProjectFolder}\n', '      disabled={isPickingProjectFolder}\n      aria-keyshortcuts={useNativePickerShortcut ? "Meta+O" : undefined}\n'],
    ['      {gt("Open in {app}", { app: fileManagerName })}\n', '      {gt("Open in {app}", { app: fileManagerName })}\n      {useNativePickerShortcut ? <Kbd aria-hidden>⌘O</Kbd> : null}\n'],
    [
      '        if (thread.runtime !== null) {\n          const stopped = await stopThreadSession({',
      `        if (environmentId === HOH_ENVIRONMENT_ID) {
          const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__;
          if (!home) throw new Error("Atelier's local engine is unavailable.");
          await home.restartAgentSession(thread.id);
        } else if (thread.runtime !== null) {
          const stopped = await stopThreadSession({`,
    ],
    [
      '          description: gt("Your next message starts a fresh session."),',
      '          description: environmentId === HOH_ENVIRONMENT_ID ? undefined : gt("Your next message starts a fresh session."),',
    ],
    ['  if (activeThreadReferenceCopyTarget !== null) {', `  const atelierThreadLink = activeThread?.environmentId === HOH_ENVIRONMENT_ID ? atelierChatLink(activeThread.id) : null;
  if (atelierThreadLink !== null) actionItems.push({
    kind: "action", value: "action:copy-atelier-chat-link", title: gt("Copy chat link"),
    searchTerms: ["copy", "chat", "link"], icon: <LinkIcon className={ITEM_ICON_CLASS} />,
    run: () => copyPromptLink(atelierThreadLink),
  });
  if (activeThreadReferenceCopyTarget !== null) {`],
    ['  const resultRows = buildCommandPaletteRows(displayedGroups);', `  const linkPath = currentView === null && newProjectFlow === null && addProjectCloneFlow === null && !isBrowsing ? atelierLinkPath(query) : null;
  if (linkPath !== null) displayedGroups = [{ value: "atelier-link", label: gt("Atelier"), items: [{
    kind: "action", value: "action:open-atelier-link", title: gt("Open Atelier link"),
    icon: <LinkIcon className={ITEM_ICON_CLASS} />, run: async () => { await navigate({ href: linkPath }); },
  }] }];
  const resultRows = buildCommandPaletteRows(displayedGroups);`],
  ], `import { nativeProjectPicker } from ${JSON.stringify(picker)};\nimport { Kbd } from "./ui/kbd";\n`
    + `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`
    + `import type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`
    + `import { atelierChatLink, atelierLinkPath } from ${JSON.stringify(resolve(UI, 'src/t3-entry/local-prompt-links.ts'))};\n`);
}

/** Providers (ProviderSettingsPanel.tsx): только поставщики VISIBLE_PROVIDER_DRIVERS, без «Add provider» и «+», без настроек, которых движок не исполняет. */
export function providerSettingsPanel(code: string): string {
  code = disableManagedCodexInstaller(code);
  return anchorPatch('ProviderSettingsPanel.tsx', code, PROVIDER_ANCHORS,
    `import { completedCheckTime } from ${JSON.stringify(resolve(UI, 'src/hoh-host/provider-check-time.ts'))};\nconst HOH_PROVIDER_DRIVERS: readonly string[] = ${JSON.stringify(VISIBLE_PROVIDER_DRIVERS)}; // HoH (vite.ts, features.ts)\nconst HohNone = (_props: Record<string, unknown>) => null;\n`);
}
export function providerInstanceCard(code: string): string {
  const setup = resolve(UI, 'src/t3-entry/hoh-screens/ProviderSetup.tsx');
  return anchorPatch('ProviderInstanceCard.tsx', code, CARD_ANCHORS,
    `import { ProviderSetup as HohProviderSetup } from ${JSON.stringify(setup)};\n`);
}

function backgroundJobControls(code: string): string {
  const component = `
function HohBackgroundJobControls({ jobId, sessionId, running }: { jobId: string; sessionId: string; running: boolean }) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [output, setOutput] = useState("");
  const invokeJob = async (method: string, params: unknown) => invokeHohEngine<unknown>("engine_request", { method, params });
  const readOutput = async () => {
    if (busy) return;
    setBusy(true); setMessage("Loading background job output…");
    try {
      const result = await invokeJob("hoh/jobs/output", { id: jobId, sessionId, from: 0 }) as { chunks?: Array<{ text: string; gapBefore?: boolean }>; lossy?: boolean };
      setOutput((result.lossy ? "Earlier output has expired. " : "") + (result.chunks ?? []).map((chunk) => (chunk.gapBefore ? "[some output expired] " : "") + chunk.text).join(""));
      setMessage("");
    } catch (error) { setMessage(error instanceof Error ? error.message : "Could not read job output."); }
    finally { setBusy(false); }
  };
  const stop = async () => {
    if (busy) return;
    setBusy(true); setMessage("Requesting stop…");
    try {
      const result = await invokeJob("hoh/jobs/kill", { id: jobId, sessionId }) as { outcome?: string };
      setMessage(result.outcome === "already-finished" ? "This job has already finished." : "Stop requested. Waiting for the job to settle…");
    } catch (error) { setMessage(error instanceof Error ? error.message : "Could not stop this job."); }
    finally { setBusy(false); }
  };
  return <div className="mt-2 space-y-2" data-hoh-background-job={jobId}>
    <div className="flex flex-wrap gap-2">
      <Button type="button" size="xs" variant="outline" disabled={busy} onClick={() => void readOutput()}>Load job output</Button>
      {running ? <Button type="button" size="xs" variant="outline" disabled={busy} onClick={() => void stop()}>Stop job</Button> : null}
    </div>
    {message ? <p role={message.startsWith("Could not") ? "alert" : "status"} className="text-xs text-muted-foreground">{message}</p> : null}
    {output ? <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded bg-muted/40 p-2 text-xs">{output}</pre> : null}
  </div>;
}
`;
  return anchorPatch('V2ItemInspector.tsx', code, [
    ['import { useRenderedAppearance } from "../../hooks/useTheme";', 'import { useRenderedAppearance } from "../../hooks/useTheme";\nimport { invoke as invokeHohEngine } from "@tauri-apps/api/core";'],
    ['function SyntaxTokens({', component + '\nfunction SyntaxTokens({'],
    ['{item.type === "dynamic_tool" ? (\n        <ToolCallBody', '{item.type === "dynamic_tool" ? (\n        <>\n        <ToolCallBody'],
    ['          outputSlot={agentMarkdown}\n        />', '          outputSlot={agentMarkdown}\n        />\n        {item.id.startsWith("background-job:") ? <HohBackgroundJobControls jobId={decodeURIComponent(item.id.slice("background-job:".length))} sessionId={props.projectedItem.sourceThreadId} running={item.status === "running" || item.status === "pending"} /> : null}\n        </>'],
  ]);
}

export function welcomeProviderActions(code: string): string {
  return applyWelcomeProviderActions(code, resolve(UI, 'src/t3-entry/hoh-screens/ProviderSetup.tsx'));
}

function welcomeAtelierLabels(code: string): string {
  return anchorPatch('WelcomePage.tsx', code, [
    ['<T>Welcome to T3 Code</T>', '<T>Welcome to Atelier</T>'],
    [`<T>
                Setting up{" "}
                <span className="text-foreground">
                  <Var>{label}</Var>
                </span>
                .
              </T>`, '<T>Setting up Atelier.</T>'],
  ]);
}

function draftHeroAtelierLabel(code: string): string {
  return anchorPatch('DraftHeroHeadline.tsx', code, [[
    '<>What should we build in HoH?</>',
    '<>What should we build in Atelier?</>',
  ]]);
}

/** Show the configured personal-chat folder in its draft before the first agent run. */
function personalChatDraftFolder(code: string): string {
  return anchorPatch('DraftHeroHeadline.tsx', code, [[
    '      {scratchWorkspaceRoot === null || isHohHomeDraft ? null : (\n        <p className="mt-2 flex h-6 w-full items-center justify-center text-sm">\n          {isScratchDraft ? projectSelector : orStartWithoutProject}\n        </p>\n      )}\n    </div>',
    '      {scratchWorkspaceRoot === null || isHohHomeDraft ? null : (\n          <p className="mt-2 flex h-6 w-full items-center justify-center text-sm">\n            {isScratchDraft ? projectSelector : orStartWithoutProject}\n          </p>\n        )}\n      {isScratchDraft && scratchWorkspaceRoot !== null ? (\n        <p data-hoh-personal-working-folder className="mt-2 flex max-w-full flex-col items-center gap-1 text-center text-xs text-muted-foreground">\n          <span><T>The working folder for this personal chat is</T></span>\n          <code className="max-w-full break-all rounded bg-muted px-2 py-1 text-foreground" dir="auto">{scratchWorkspaceRoot}</code>\n        </p>\n      ) : null}\n    </div>',
  ]]);
}

function welcomeRoute(code: string): string {
  const homeNavigation = '        await navigate({ to: "/", replace: true });';
  return anchorPatch('welcome.tsx', code, [
    ['  const openNewThread = useNewThreadHandler();',
      `  const openNewThread = useNewThreadHandler();
  const projects = useProjects();
  const { openScratchProject } = useScratchProject();`],
    [homeNavigation, `        if (environmentId === HOH_ENVIRONMENT_ID && projects.length === 0) {
          const project = await openScratchProject(environmentId);
          if (project) {
            await openNewThread(scopeProjectRef(project.environmentId, project.id), { replace: true })
              .catch(() => navigate({ to: "/", replace: true }));
            return;
          }
        }
${homeNavigation}`],
  ], `import { scopeProjectRef } from "@t3tools/client-runtime/environment";
import { useProjects } from "../state/entities";
import { useScratchProject } from "../hooks/useScratchProject";
import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(UI, 'src/hoh-host/config.ts'))};
`);
}

function keybindingSettings(code: string): string {
  return anchorPatch('KeybindingsSettings.tsx', code, [
    [
      '  const availableEditors = primaryEnvironment?.serverConfig?.availableEditors ?? [];',
      `  const localFile = primaryEnvironment?.environmentId === HOH_ENVIRONMENT_ID && keybindingsConfigPath !== KEYBINDINGS_LOCATION;
  const reportedEditors = primaryEnvironment?.serverConfig?.availableEditors ?? [];
  const availableEditors = localFile && reportedEditors.length === 0 ? ["file-manager"] as const : reportedEditors;`,
    ], [
      'disabled={!keybindingsConfigPath || !canOpenKeybindingsFile}',
      'disabled={!keybindingsConfigPath || !canOpenKeybindingsFile || keybindingsConfigPath === KEYBINDINGS_LOCATION || availableEditors.length === 0}',
    ], [
      'headerAction={!isElectron ? <BrowserKeybindingNotice /> : null}',
      'headerAction={!isElectron && !isTauri() ? <BrowserKeybindingNotice /> : null}',
    ],
  ], `import { isTauri } from "@tauri-apps/api/core";
import { HOH_ENVIRONMENT_ID, KEYBINDINGS_LOCATION } from ${JSON.stringify(resolve(UI, 'src/hoh-host/config.ts'))};\n`);
}

function keybindingConfigWarning(code: string): string {
  return anchorPatch('KeybindingsConfigWarning.tsx', code, [
    [
      '  const openInEditor = useOpenInPreferredEditor(environmentId, availableEditors);',
      `  const localFile = environmentId === HOH_ENVIRONMENT_ID && configPath !== KEYBINDINGS_LOCATION;
  const editors = localFile && availableEditors.length === 0 ? ["file-manager"] as const : availableEditors;
  const openInEditor = useOpenInPreferredEditor(environmentId, editors);`,
    ], [
      'disabled={!canOpenEditor || !configPath || availableEditors.length === 0}',
      'disabled={!canOpenEditor || !configPath || configPath === KEYBINDINGS_LOCATION || editors.length === 0}',
    ],
  ], `import { HOH_ENVIRONMENT_ID, KEYBINDINGS_LOCATION } from ${JSON.stringify(resolve(UI, 'src/hoh-host/config.ts'))};\n`);
}

/** Имена тем в Appearance → Themes: без названий продуктов T3 («T3 Code» → «Default», «T3 Chat» → «Chat»). */
export function themeCards(code: string): string {
  return anchorPatch('ThemePreviewCircles.tsx', code, [['label: "T3 Code",', 'label: "Default",']]);
}
/** Добавляет темы HoH в Appearance → Themes. */
export function themeSettings(code: string): string {
  return anchorPatch('ThemeSettings.tsx', code, [
    ['const MAINTAINER_THEMES: ReadonlyArray<ThemeDefinition> = [\n', 'const MAINTAINER_THEMES: ReadonlyArray<ThemeDefinition> = [\n  COBALT_THEME,\n  HOH_THEME,\n  MINT_GLASS_THEME,\n  MIDNIGHT_PRISM_THEME,\n'],
    ['    <div className="space-y-3">\n', '    <div className="space-y-3">\n      <HohProjectGroupingSetting />\n      <HohWallpaperSetting />\n'],
    ['          {/* HoH (ui/T3-MAP.md): импорт тем VS Code / Open VSX выключен — кнопки «Add theme» нет. */}', `          <Button size="xs" variant="outline" onClick={() => onImportOpenChange(true)}>
            <PlusIcon />
            <T>Import theme</T>
          </Button>`],
  ], 'import { COBALT_THEME, HOH_THEME, MINT_GLASS_THEME, MIDNIGHT_PRISM_THEME } from "@t3tools/shared/themePalettes";\nimport { ProjectGroupingSetting as HohProjectGroupingSetting } from ' + JSON.stringify(PROJECT_GROUPING_SETTING) + ';\nimport { WallpaperSetting as HohWallpaperSetting } from ' + JSON.stringify(WALLPAPER_SETTING) + ';\n');
}
function themeImportDialog(code: string): string {
  const searchAnchor = '      <ThemeSearchSection\n';
  const localImportAnchor = '      {(() => {\n        const dropHandlers';
  const from = code.indexOf(searchAnchor);
  const to = code.indexOf(localImportAnchor, from);
  if (from < 0 || to < 0) throw new Error('ThemeImportDialog.tsx: missing theme import sections');
  return anchorPatch('ThemeImportDialog.tsx', code, [
    ['import { ThemeSearchSection } from "./ThemeSearchSection";\n', ''],
    [code.slice(from, to), ''],
    ['<T>Add a theme</T>', '<T>Import a theme</T>'],
    ['gt("Drop T3 Code or VS Code .json files")', 'gt("Drop a theme JSON file")'],
  ]);
}
export function themePalettes(code: string): string {
  const midnightPrismId = JSON.stringify('hoh.midnight-prism');
  const themes = `export const HOH_THEME: ThemeDefinition = { id: "hoh", label: "HoH", appearance: "dark", colors: ${JSON.stringify(HOH_THEME_COLORS)} };\n`
    + `export const COBALT_THEME: ThemeDefinition = ${JSON.stringify({ id: 'hoh.glass-cobalt', label: cobaltFile.name, appearance: cobaltFile.appearance, colors: cobaltFile.colors, css: cobaltFile.css })};\n`
    + `export const MINT_GLASS_THEME: ThemeDefinition = ${JSON.stringify({ id: 'hoh.mint-glass', label: mintGlassFile.name, appearance: mintGlassFile.appearance, colors: mintGlassFile.colors })};\n`
    + `export const MIDNIGHT_PRISM_THEME: ThemeDefinition = { id: ${midnightPrismId}, label: "Midnight Prism", appearance: "dark", colors: ${JSON.stringify(MIDNIGHT_PRISM_COLORS)} };\n`;
  return anchorPatch('themePalettes.ts', code, [
    ['label: "T3 Chat",', 'label: "Chat",'],
    ['export const BUILT_IN_THEME_IDS = ["t3-chat",', `export const BUILT_IN_THEME_IDS = ["hoh.glass-cobalt", "hoh", "hoh.mint-glass", ${midnightPrismId}, "t3-chat",`],
    ['export const BUILT_IN_THEMES: ReadonlyArray<ThemeDefinition> = [\n', themes + 'export const BUILT_IN_THEMES: ReadonlyArray<ThemeDefinition> = [\n  COBALT_THEME,\n  HOH_THEME,\n  MINT_GLASS_THEME,\n  MIDNIGHT_PRISM_THEME,\n'],
  ]);
}

/**
 * Главная (HOH-41 В2б) — пустой разговор T3 целиком: `/` у T3 открывает черновик, в нём их поле ввода (чип модели с уровнями,
 * Permissions, выбор проекта, отправка). Над полем подставлено содержимое главной (hoh-screens/HomeBody.tsx):
 * ChatView.tsx — колонка вместо центрирования в «пустом» состоянии и тело главной над заголовком черновика.
 */
const HOME_BODY = resolve(UI, 'src/t3-entry/hoh-screens/HomeBody.tsx');
const SIDEBAR_TOP = resolve(UI, 'src/t3-entry/hoh-screens/SidebarTop.tsx');
const SIDEBAR_TOGGLE = resolve(UI, 'src/t3-entry/hoh-screens/SidebarToggle.tsx');
const SIDEBAR_PAGES = resolve(UI, 'src/t3-entry/hoh-screens/pages.ts');
const STEEL_BACKDROP = resolve(UI, 'src/t3-entry/hoh-screens/SteelBackdrop.tsx');

// Tauri needs a titlebar hit area before a chat header exists.
const NATIVE_TITLEBAR = [
  '{isElectron ? <WorkspacePageHeader electron /> : null}',
  '{(isElectron || isTauri()) && <WorkspacePageHeader electron={isElectron} className={isElectron ? undefined : "absolute inset-x-0 top-0"} />}',
] as const;
const TAURI_IMPORT = 'import { isTauri } from "@tauri-apps/api/core";\n';
function chatIndexHome(code: string): string {
  const pageStore = `import { useSyncExternalStore as useHohPageStore } from "react";\nimport { pages as hohPages } from ${JSON.stringify(SIDEBAR_PAGES)};\n`;
  return anchorPatch('_chat.index.tsx', code, [
    ['  const router = useRouter();', `  const router = useRouter();
  const hohPage = useHohPageStore(hohPages.subscribe, hohPages.current, () => null);`],
    ['    // Starting a draft after the user has left would replace the page they picked.', `    // A Workspace page can create the first scratch project to prepare its own draft.
    if (hohPages.current()?.startsWith("workspace:")) return;
    // Starting a draft after the user has left would replace the page they picked.`],
    ['  }, [attempt, handleNewThread, mostRecentProject]);', '  }, [attempt, handleNewThread, mostRecentProject, hohPage]);'],
    ['  if (mostRecentProject !== null) {', '  if (mostRecentProject !== null && !hohPage?.startsWith("workspace:")) {'],
    ['    void handleNewThread(projectRef, { replace: true })',
      `    // The landing route can reopen the project draft that New chat just docked.
    // Clear the view marker before navigation so that draft can render Home.
    try { sessionStorage.removeItem("hoh-project-new-chat"); } catch { /* Storage is optional. */ }
    window.dispatchEvent(new CustomEvent("hoh-project-new-chat", { detail: null }));
    void handleNewThread(projectRef, { replace: true })`,
    ], NATIVE_TITLEBAR,
    ['  return bootstrapped ? <NoProjectsHero /> : null;', '  return bootstrapped ? <><NoProjectsHero /><DesktopUpdateReady /></> : null;'],
  ], TAURI_IMPORT + pageStore + DESKTOP_UPDATE_READY);
}
export function chatViewHome(code: string): string {
  return anchorPatch('ChatView.tsx', code, [
    ['  const runtimeMode =\n    activeThread?.runtimeMode === "unknown" ? "unknown" :',
      `  const runtimeMode = document.documentElement.dataset.atelierLan
    ? (isServerThread ? activeThread?.runtimeMode ?? "unknown" : "approval-required")
    : activeThread?.runtimeMode === "unknown" ? "unknown" :`],
    ['  const canOperateThread = useEnvironmentScope(environmentId, AuthOrchestrationOperateScope);', '  const canOperateEnvironment = useEnvironmentScope(environmentId, AuthOrchestrationOperateScope);'],
    ['  const serverProjection = serverThreadProjection?.projection ?? null;', '  const serverProjection = serverThreadProjection?.projection ?? null;\n  const archivedLocalThread = environmentId === HOH_ENVIRONMENT_ID && serverProjection?.thread.archivedAt != null;\n  const canOperateThread = canOperateEnvironment && !archivedLocalThread;'],
    [
      '    !isServerThread || serverProjection === null\n      ? null\n      : deriveResumableRunId',
      '    !isServerThread || serverProjection === null || (environmentId === HOH_ENVIRONMENT_ID && hasHeldQueuedRuns)\n      ? null\n      : deriveResumableRunId',
    ],
    ['  const composerMounted = !showProviderSubagentBar;', '  const composerMounted = !showProviderSubagentBar && !archivedLocalThread;'],
    ['    pendingApprovals,\n    pendingUserInputs,\n    activePendingApproval,', '    pendingApprovals,\n    pendingUserInputs,\n    activePendingApproval,\n    supportsQuestionAttachments: activeQuestionSupportsAttachments,'],
    ['supportsQuestionAttachments={supportsQuestionAttachments}', 'supportsQuestionAttachments={activeQuestionSupportsAttachments}'],
    ['  const freshSessionAvailable =\n    activeMessageCount > 0 && serverConfig?.environment.capabilities.freshContext === true;', `  const freshSessionAvailable =
    activeMessageCount > 0 && serverConfig?.environment.capabilities.freshContext === true &&
    (environmentId !== HOH_ENVIRONMENT_ID || (canOperateThread && conversationProviderStatus !== null &&
      conversationProviderStatus.instanceId === activeThreadModelInstanceId &&
      "supportsFreshContext" in conversationProviderStatus && conversationProviderStatus.supportsFreshContext === true));`],
    ['                  onReplyToResponse={replyToResponseStable}', '                  onReplyToResponse={composerMounted && canOperateThread ? replyToResponseStable : undefined}'],
    ['            data-chat-header\n', '            data-chat-header\n            data-tauri-drag-region="deep"\n'],
    ['              parentThreadLink={headerParentThreadLink}', `              parentThreadLink={headerParentThreadLink}
              delegateTaskAction={environmentId === HOH_ENVIRONMENT_ID && isServerThread && canOperateThread && !isProviderSubagent ? (
                <DelegateTask key={activeThread.id} environmentId={activeThread.environmentId} threadId={activeThread.id}
                  currentModel={activeThread.modelSelection} entries={providerInstanceEntries} settings={settings} onOpenThread={onOpenRelatedThreadStable} />
              ) : null}`],
    [`    const result = await interruptThreadTurn({
      environmentId,
      input: { threadId: activeThread.id, ...(activeRuntime?.activeRunId ? { runId: activeRuntime.activeRunId } : {}) },
    });`, `    const immediateStop =
      activeThread.environmentId === HOH_ENVIRONMENT_ID && activeThread.modelSelection.instanceId === KIMI_INSTANCE_ID;
    if (immediateStop) ++composerSendGeneration(sendInFlightRef).current;
    const result = await interruptThreadTurn({
      environmentId,
      input: { threadId: activeThread.id, immediateStop, ...(activeRuntime?.activeRunId ? { runId: activeRuntime.activeRunId } : {}) },
    });`],
    ['            errorCode: serverRuntime?.lastErrorCode ?? null,', '            errorCode: serverRuntime?.lastErrorCode ?? null,\n            failureMessage: serverRuntime?.lastError ?? null,'],
    ['const isGitRepo = liveIsGitRepo ?? recallCheckoutIsRepo(environmentId, gitStatusCwd) ?? true;',
      'const isGitRepo = serverProjection?.thread.localWorktree?.state !== "removed" && (liveIsGitRepo ?? recallCheckoutIsRepo(environmentId, gitStatusCwd) ?? false);'],
    ['                                  showGitControls={isGitRepo}', '                                  showGitControls={isGitRepo && activeProject?.id !== "hoh-project" && serverConfig?.environment.capabilities.localWorktrees === true}'],
    ['                  isGitRepo={isGitRepo}\n                  envLocked={envLocked}', '                  isGitRepo={isGitRepo}\n                  localGitWrite={activeProject?.id !== "hoh-project" && serverConfig?.environment.capabilities.localGitWrite === true}\n                  envLocked={envLocked}'],
    ['sendDisabledReason={\n                                  !canOperateThread', 'sendDisabledReason={\n                                  serverProjection?.thread.localWorktree?.state === "removed"\n                                    ? gt("This worktree was removed. Start a new chat to continue.")\n                                    : !canOperateThread'],
    ['  const gitStatusCwd = activeThread?.worktreePath ?? gitCwd;', '  const gitStatusCwd = isServerThread ? (activeThread?.worktreePath ?? gitCwd) : (activeProject?.workspaceRoot ?? gitCwd);'],
    [
      '  const startFromOrigin = isLocalDraftThread\n    ? (draftThread?.startFromOrigin ?? false)\n    : canOverrideServerThreadEnvMode\n      ? (pendingServerThreadStartFromOriginByThreadId[activeThread?.id ?? ""] ??\n        activeProjectSettings.settings.newWorktreesStartFromOrigin)\n      : false;',
      '  const startFromOrigin = false;',
    ],
    ['"pointer-events-none absolute inset-0 z-20 flex items-center [@media(max-height:34rem)]:items-end"', '"hoh-draft-hero pointer-events-none absolute inset-0 z-20 flex flex-col justify-end"'],
    ['              <div ref={draftHeroTransitionGroupRef} className="chat-composer-lane w-full">', '              {isDraftHeroState ? <HohHomeBody /> : null}\n              <div ref={draftHeroTransitionGroupRef} className="chat-composer-lane w-full">'],
    ['            <ChatBannerLane\n', '            {archivedLocalThread ? <p role="status" className="px-4 py-2 text-center text-sm text-muted-foreground">{gt("This chat is archived. Restore it from Archive to continue.")}</p> : isServerThread ? <UnconfirmedSendAction threadId={routeThreadRef.threadId} /> : null}\n            <ChatBannerLane\n'],
    ['              <WorkspaceMutationIdContext value={workspaceMutationId}>\n                <ThreadTimeline', '              {!embedded && !backgroundThread && !threadDetailLoading ? <DesktopUpdateReady /> : null}\n              <WorkspaceMutationIdContext value={workspaceMutationId}>\n                <ThreadTimeline'],
    ['      if (!scriptId || !activeProject || !canOperateTerminal) return undefined;',
      '      if (!scriptId || !activeProject || (!canOperateTerminal && (activeProject.id === "hoh-project" || !readProjectActionsForShortcut(environmentId)))) return undefined;'],
  ], COMPOSER_STOP_IMPORT + DESKTOP_UPDATE_READY + `import { readProjectActions as readProjectActionsForShortcut } from ${JSON.stringify(resolve(UI, 'src/t3-entry/project-actions.ts'))};\nimport { UnconfirmedSendAction } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/UnconfirmedSendAction.tsx'))};\nimport { HomeBody as HohHomeBody } from ${JSON.stringify(HOME_BODY)};\nimport { DelegateTask } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/DelegateTask.tsx'))};\n`);
}

function atelierComposerSend(code: string) {
  return anchorPatch('useComposerSend.ts', code, [
    ['    if (freshSessionAvailable && composerHoldsOnlyText && isClearComposerCommand(trimmed)) {', `    if (environmentId === HOH_ENVIRONMENT_ID && !freshSessionAvailable && composerHoldsOnlyText && isClearComposerCommand(trimmed)) {
      toastManager.add(stackedThreadToast({
        type: "warning", title: m(msg("Fresh context is unavailable in this chat.")),
      }));
      return;
    }
    if (freshSessionAvailable && composerHoldsOnlyText && isClearComposerCommand(trimmed)) {`],
    [
      '    const promptForSend = withReplyReference(draftPrompt, replyTo);\n',
      `    const promptForSend = withReplyReference(draftPrompt, replyTo);
    const localCodexFeedback = environmentId === HOH_ENVIRONMENT_ID && ctxSelectedProvider === "codex"
      ? parseCodexFeedbackCommand(promptRef.current) : null;
    if (localCodexFeedback && queuedRunEdit.isEditing) {
      toastManager.add(stackedThreadToast({
        type: "warning",
        title: m(msg("Finish editing the queued message before sending feedback.")),
      }));
      return;
    }
`,
    ],
    [
      '    if (feedbackCommand && multipleModelSelections === null) {\n      if (!isServerThread || activeThread.activeProviderThreadId === null) {',
      `    if (localCodexFeedback && (!feedbackCommand || multipleModelSelections !== null || replyTo !== null)) {
      toastManager.add(stackedThreadToast({
        type: "warning",
        title: m(msg("Send feedback as plain text in one Codex chat.")),
      }));
      return;
    }
    if (feedbackCommand && multipleModelSelections === null) {
      if (!isServerThread || (!localCodexFeedback && activeThread.activeProviderThreadId === null)) {`,
    ],
    [
      '          clearDraft: () => {\n            promptRef.current = "";',
      `          clearDraft: () => {
            if (localCodexFeedback) return; // The native window has yet to confirm the upload.
            promptRef.current = "";`,
    ],
    [
      `          upload: () =>
            uploadThreadFeedback({
              environmentId: activeThread.environmentId,
              input: { threadId: activeThread.id, ...feedbackCommand },
            }),`,
      `          upload: async () => {
            const result = await uploadThreadFeedback({
              environmentId: activeThread.environmentId,
              input: { threadId: activeThread.id, ...feedbackCommand },
            });
            if (localCodexFeedback && result._tag === "Success" &&
                currentRouteThreadKeyRef.current === routeThreadKey && promptRef.current === draftPrompt) {
              promptRef.current = "";
              setComposerDraftPrompt(composerDraftTarget, "");
              composerRef.current?.resetCursorState();
            }
            return result;
          },`,
    ],
    ['  const composerSendGenerationRef = useRef(0);', `  const localSendGenerationRef = useRef(0);
  const composerSendGenerationRef = environmentId === HOH_ENVIRONMENT_ID ? composerSendGeneration(sendInFlightRef) : localSendGenerationRef;`],
    ['    const sendGeneration = ++composerSendGenerationRef.current;', `    const kimiSend = environmentId === HOH_ENVIRONMENT_ID && ctxSelectedModelSelection.instanceId === KIMI_INSTANCE_ID;
    const sendGeneration = ++composerSendGenerationRef.current;
    const isCurrentSend = () => composerSendGenerationRef.current === sendGeneration;`],
    ['        isCurrentSend: () => composerSendGenerationRef.current === sendGeneration,', '        isCurrentSend,'],
    ['    if (failure === null && compactBeforeSend) {', `    const discardStoppedSend = (beforeLaunch = false) => {
      const restoredDraftId = beforeLaunch ? recoverSubmittedDraft(threadIdForSend) : null;
      if (sentDraftThreadRef && restoredDraftId === null) {
        clearBackgroundDraftSubmissionByRef(sentDraftThreadRef);
      }
      setOptimisticUserMessages((existing) => existing.filter((message) => message.id !== messageIdForSend));
      optimisticBlobPreviews.release(optimisticMessage);
      if (turnUsesAttachmentUploads && restoredDraftId === null) releaseDraftAttachments(composerAttachmentsSnapshot);
      sendInFlightRef.current = false;
      setSetupQueueSendThreadKey((current) => current === activeThreadKey ? null : current);
      setDockedDraftHeroThreadKey((current) => current === activeThreadKey ? null : current);
      if (!sendQueuesBehindSetup) resetLocalDispatch();
    };
    if (kimiSend && !isCurrentSend()) {
      discardStoppedSend(true);
      return;
    }
    if (failure === null && compactBeforeSend) {`],
    ['    const isOnSubmittedDraft = (id: DraftId) =>', `    if (kimiSend && !isCurrentSend()) {
      discardStoppedSend(true);
      return;
    }
    const isOnSubmittedDraft = (id: DraftId) =>`],
    ['          dispatchMode: turnDispatchMode,', `          dispatchMode: turnDispatchMode,
          ...(kimiSend ? { isCurrentSend, resendAfterSocketLoss: false } : {}),`],
    ['      if (startResult._tag === "Failure") {', `      if (kimiSend && !isCurrentSend() && !sentDraftThreadRef) {
        discardStoppedSend();
        return;
      }
      if (startResult._tag === "Failure") {`],
    ['                  await navigate({ ...draftRoute, replace: true });', `                  hohPages.preserveOnNavigationTo(router.buildLocation(draftRoute).pathname);
                  await navigate({ ...draftRoute, replace: true });`],
    ['    sendInFlightRef.current = true;\n    const ready = await refresh.finally(', `    const sendGeneration = composerSendGenerationRef.current;
    sendInFlightRef.current = true;
    const ready = await refresh.finally(`],
    ['    if (ready) return onSendLatest(...args);', '    if (ready && composerSendGenerationRef.current === sendGeneration) return onSendLatest(...args);'],
  ], COMPOSER_STOP_IMPORT + `import { pages as hohPages } from ${JSON.stringify(SIDEBAR_PAGES)};\n`);
}

function atelierQuestionAttachments(code: string) {
  return anchorPatch('usePendingThreadRequests.ts', code, [
    ['    supportsQuestionAttachments,\n    composerDraftTarget,', '    supportsQuestionAttachments: environmentSupportsQuestionAttachments,\n    composerDraftTarget,'],
    ['  const activePendingUserInput = pendingUserInputs[0] ?? null;', `  const activePendingUserInput = pendingUserInputs[0] ?? null;
  const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__;
  const supportsQuestionAttachments = environmentSupportsQuestionAttachments && (
    environmentId !== HOH_ENVIRONMENT_ID || (activeThreadId !== null && activePendingUserInput !== null &&
      home?.canAttachToQuestion(activeThreadId, activePendingUserInput.requestId) === true)
  );`],
    ['    pendingApprovals,\n    pendingUserInputs,', '    pendingApprovals,\n    pendingUserInputs,\n    supportsQuestionAttachments,'],
  ], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\nimport type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`);
}

function atelierQuestionAttachmentUploads(code: string) {
  return anchorPatch('attachmentUploadQueue.ts', code, [[
    '      sizeBytes: file.size,', `      sizeBytes: file.size,
      ...(job.environmentId === HOH_ENVIRONMENT_ID && typeof job.draftTarget === "string" &&
        job.draftTarget.startsWith(encodeURIComponent(JSON.stringify(HOH_ENVIRONMENT_ID)) + ":question-")
        ? { questionDraftKey: job.draftTarget } : {}),`,
  ]], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`);
}

function atelierQuestionAttachmentContract(code: string) {
  return anchorPatch('contracts/assets.ts', code, [
    [String.raw`|blob:[^\s]+)$/u`, String.raw`|blob:[^\s]+|hoh-preview:\/\/localhost\/[a-f0-9]{48})$/u`],
    ['  type: Schema.optionalKey(Schema.Literal("image")),\n  name: TrimmedNonEmptyString.check(Schema.isMaxLength(255)),',
      '  type: Schema.optionalKey(Schema.Literal("image")),\n  questionDraftKey: Schema.optional(TrimmedNonEmptyString.check(Schema.isMaxLength(4096))),\n  name: TrimmedNonEmptyString.check(Schema.isMaxLength(255)),'],
    ['const FileAttachmentCreateUploadUrlInput = Schema.Struct({',
      'const FileAttachmentCreateUploadUrlInput = Schema.Struct({\n  questionDraftKey: Schema.optional(TrimmedNonEmptyString.check(Schema.isMaxLength(4096))),'],
  ]);
}

function kimiThreadCommands(code: string) {
  return anchorPatch('operations/commands.ts', code, [
    ['export interface StartThreadTurnInput extends ThreadCommandInput {', 'export interface StartThreadTurnInput extends ThreadCommandInput {\n  readonly isCurrentSend?: () => boolean;'],
    ['export interface InterruptThreadTurnInput extends ThreadCommandInput {', 'export interface InterruptThreadTurnInput extends ThreadCommandInput {\n  readonly immediateStop?: boolean;'],
    [`  input: StartThreadTurnInput,
) {
  const commandId = yield* allocateCommandId(input);`, `  input: StartThreadTurnInput,
) {
  const commandId = yield* allocateCommandId(input);
  if (input.isCurrentSend?.() === false) return yield* Effect.interrupt;`],
    ['  const context = remapComposerContextAttachments(', '  if (input.isCurrentSend?.() === false) return yield* Effect.interrupt;\n  const context = remapComposerContextAttachments('],
    ['    return yield* request(ORCHESTRATION_V2_WS_METHODS.launchThread, {', `    if (input.isCurrentSend?.() === false) return yield* Effect.interrupt;
    return yield* request(ORCHESTRATION_V2_WS_METHODS.launchThread, {`],
    [`    const config = yield* getInitialServerConfig();
    if (config.environment.capabilities.threadStop === true) {`, `    if (input.immediateStop || (yield* getInitialServerConfig()).environment.capabilities.threadStop === true) {`],
  ]);
}

function timelineMessageEdit(code: string): string {
  const editAction = resolve(UI, 'src/t3-entry/hoh-screens/EditUserMessageAction.tsx');
  return anchorPatch('TimelineUserMessageRow.tsx', code, [[
    '        {copyText && (',
    `        {ctx.threadRef && ctx.canOperateThread && userMessage.attribution === null && (
          <HohEditUserMessageAction
            threadId={ctx.threadRef.threadId}
            messageId={row.message.id}
            text={replaceComposerContextReferences(resolvedContext.text, (reference) =>
              reference.kind === "thread" || reference.kind === "response" ? reference.source : reference.label,
            )}
            disabled={busy}
            onOpenChat={ctx.onOpenThread}
          />
        )}
        {copyText && (`,
  ], [
    '  const revertTurnCount = row.revertTurnCount;\n  const attachmentReferences',
    '  const activity = use(TimelineRowActivityCtx);\n  const busy = activity.isWorking || activity.isRevertingCheckpoint;\n  const attachmentReferences',
  ]], `import { EditUserMessageAction as HohEditUserMessageAction } from ${JSON.stringify(editAction)};\n`);
}

function timelineResponseFork(code: string) {
  return anchorPatch('TimelineAssistantRows.tsx', code, [[
    `  const canFork = canForkProjectedAssistantItem({
    projectedItem,
    capabilities: support.providerSession?.capabilities,
  });`,
    `  const runIdForFork = projectedItem.item.runId;
  const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__;
  const canFork = ctx.activeThreadEnvironmentId === HOH_ENVIRONMENT_ID
    ? ctx.canOperateThread && runIdForFork !== null && home?.canForkFromRun(projectedItem.sourceThreadId, runIdForFork) === true
    : canForkProjectedAssistantItem({ projectedItem, capabilities: support.providerSession?.capabilities });`,
  ]], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`
    + `import type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`);
}
/** SidebarTop combines the HoH navigation with T3 search, project controls, and chat organization. */
export function sidebarList(code: string): string {
  return anchorPatch('Sidebar.tsx', code, [
    ['import { SidebarHeaderIconButton, SidebarThreadHeader } from "./sidebar/SidebarThreadHeader";', 'import { SidebarHeaderIconButton } from "./sidebar/SidebarThreadHeader";\nimport { SidebarTop as SidebarThreadHeader } from ' + JSON.stringify(SIDEBAR_TOP) + ';'],
    [`    items.push({ kind: "marker", marker: "settled-header" });
    const settledRows = rowsOf(renderedSettledThreads, "settled");
    items.push({ kind: "marker", marker: "settled-placeholder" });
    items.push(...settledRows);`, `    if (settledCount > 0) {
      items.push({ kind: "marker", marker: "settled-header" });
      items.push({ kind: "marker", marker: "settled-placeholder" });
      items.push(...rowsOf(renderedSettledThreads, "settled"));
    }`],
    ['                <T>No chats yet</T>', '                settledCount > 0 ? <T>No active chats</T> : <T>No chats yet</T>'],
    ['scopedProjectGroups.length > 0 || (group.pinned && !group.archived)', '!group.archived'],
    ['section === "active" || section === "pinned" || section === "working";', 'false;'],
    // Пустой черновик (разговор без первого сообщения: хост даёт ему latestUserMessageAt = null) в «Recent chats» не показывается.
    ['  const threads = useQuietThreadShells();', '  const allThreads = useQuietThreadShells();\n  const threads = useHohMemo(() => allThreads.filter((thread) => thread.latestUserMessageAt != null), [allThreads]);'],
    ['  const handleNewThreadClick = (_event?: ReactMouseEvent) => {', '  const scratch = useHohScratchProject();\n  const scratchId = scratch.scratchEnvironmentId(null);\n  const handleNewThreadClick = (_event?: ReactMouseEvent) => {'],
    ['      if (!started) openCommandPalette({ open: "new-thread-in" });', `      if (!started) {
        if (scratchId === null) openCommandPalette({ open: "new-thread-in" });
        else void scratch.startScratchThread(scratchId);
      }`],
    ['        ref={sidebarContentRef}', '        ref={sidebarContentRef}\n        data-hoh-hide-in-rail=""'],
    ['newThreadDisabled={projects.length === 0}', 'newThreadDisabled={projects.length === 0 && scratchId === null}'],
  ], 'import { useMemo as useHohMemo } from "react";\nimport { useScratchProject as useHohScratchProject } from "~/hooks/useScratchProject";\n');
}
function sidebarLayout(code: string): string {
  return anchorPatch('AppSidebarLayout.tsx', code, [
    ['      <SidebarProvider\n', '      <SidebarProvider\n        data-hoh-shell={showSidebar ? "" : undefined}\n'],
    ['    "--sidebar-width":', '    "--sidebar-width-icon": "72px",\n    "--sidebar-width":'],
    ['collapsible="offcanvas"', 'collapsible="icon"'],
    ['  const { toggleSidebar } = useSidebar();', '  const { isMobile, toggleSidebar } = useSidebar();'],
    ['      {showSidebar ? (\n        <Tooltip>', '      {showSidebar && isMobile ? (\n        <Tooltip>'],
    ['        {children}\n        <BackgroundThreadAnnouncer />', '        {showSidebar ? <HohSteelBackdrop /> : null}\n        {children}\n        <BackgroundThreadAnnouncer />'],
  ], `import { SteelBackdrop as HohSteelBackdrop } from ${JSON.stringify(STEEL_BACKDROP)};\n`);
}

export function sidebarChrome(code: string): string {
  const update = resolve(import.meta.dirname, 'hoh-screens/SidebarUpdateButton.tsx');
  return anchorPatch('SidebarChrome.tsx', code, [
    ['  SidebarTrigger,\n', ''],
    ['aria-label={gt("T3 Code home")}', 'aria-label={gt("Atelier home")}'],
    ['"relative flex h-[var(--workspace-topbar-height)] shrink-0 flex-row items-center gap-2 pr-3"', '"hoh-sidebar-header relative flex shrink-0 items-center"'],
    ['        isElectron && "drag-region",\n      )}\n    >', '        isElectron && "drag-region",\n      )}\n      data-hoh-sidebar-header=""\n      data-tauri-drag-region="deep"\n    >'],
    [`      <div className="relative top-[calc(var(--workspace-controls-top)-env(safe-area-inset-top))] z-10 ml-[calc(var(--workspace-controls-left)+1px-env(safe-area-inset-left))] flex shrink-0 items-center md:hidden">
        <SidebarTrigger
          variant={backdropVariant ? "media-navigation" : "ghost"}
          className="relative top-auto translate-y-0"
          aria-label={gt("Toggle main sidebar")}
        />
      </div>
`, ''],
    ['className="relative z-10 flex h-8 min-w-0 flex-1 flex-wrap content-start items-center gap-x-2 overflow-hidden py-0.5"', 'className="hoh-sidebar-identity relative z-10 min-w-0 flex-1"'],
    ['<div className="hidden items-center md:flex">', '<div className="hidden items-center md:flex" data-hoh-hide-in-rail="">'],
    ['<div className="ml-1 flex h-7 items-center">', '<div className="mt-1 flex items-center" data-hoh-hide-in-rail="">'],
    ['      </div>\n    </div>\n  );\n});\n\nexport function SidebarBrandWidthProbe', `      </div>
      <span className="hoh-sidebar-version" data-hoh-rail-label="" title={APP_VERSION}>
        v{APP_VERSION}
      </span>
      <HohSidebarToggle />
    </div>
  );
});

export function SidebarBrandWidthProbe`],
    ['function SidebarBrand({ onBackdrop }: { onBackdrop: boolean }) {\n  const gt = useGT();', 'function SidebarBrand({ onBackdrop }: { onBackdrop: boolean }) {\n  const gt = useGT();\n  const { isMobile, setOpenMobile } = useSidebar();'],
    ['"relative z-10 ml-[var(--workspace-titlebar-content-left)] hidden h-7 w-fit min-w-0 shrink-0 items-center overflow-hidden rounded-md outline-hidden ring-ring focus-visible:ring-2 focus-visible:ring-inset md:flex"', '"hoh-sidebar-brand relative z-10 flex min-w-0 items-center outline-hidden ring-ring focus-visible:ring-2 focus-visible:ring-inset"'],
    ['      to="/"\n    >\n      <SidebarBrandMark onBackdrop={onBackdrop} />', `      to="/"
      onClick={() => {
        hohSidebarPages.close();
        if (isMobile) setOpenMobile(false);
      }}
    >
      <span className="hoh-sidebar-avatar"><SidebarBrandMark /></span>
      <span className="hoh-sidebar-brand__name" data-hoh-rail-label="">Atelier</span>`],
    ['<SidebarBrandMark onBackdrop={false} />', '<SidebarBrandMark />'],
    [`function SidebarBrandMark({ onBackdrop }: { onBackdrop: boolean }) {
  return (
    <span className="inline-flex min-w-0 items-baseline gap-1 text-sm font-medium tracking-tight">
      <T3Wordmark aria-label="T3" className="h-[1cap] w-auto shrink-0" />
      <span
        className={cn(
          "truncate [text-box:trim-both_cap_alphabetic] supports-[text-box:trim-both_cap_alphabetic]:py-1",
          onBackdrop ? "text-white/70" : "text-muted-foreground",
        )}
      >
        {/* HoH (ui/T3-MAP.md): имя продукта — HoH, знак — эмблема HoH (замена T3Wordmark.tsx). */}
        {"HoH"}
      </span>
    </span>
  );
}`, `function SidebarBrandMark() {
  return <T3Wordmark className="block shrink-0" />;
}`],
    ['<SidebarMenuButton aria-label={label} onClick={onClick} size="icon">\n              {icon}\n            </SidebarMenuButton>', '<SidebarMenuButton className="hoh-side__action" aria-label={label} onClick={onClick}>\n              {icon}\n              <span data-hoh-rail-label="">{label}</span>\n            </SidebarMenuButton>'],
    ['<SidebarMenu className="flex-row items-center">', '<SidebarMenu className="hoh-sidebar-utilities flex-row flex-wrap items-center">'],
    [`          <SidebarUtilityItem
            icon={<SettingsIcon />}
            label={gt("Settings")}
            onClick={handleSettingsClick}
          />`, `          <SidebarMenuItem className="w-full">
            <SidebarMenu className="hoh-sidebar-settings-row flex-row items-center">
              <SidebarUtilityItem
                icon={<SettingsIcon />}
                label={gt("Settings")}
                onClick={handleSettingsClick}
              />
              <HohSidebarUpdateButton />
            </SidebarMenu>
          </SidebarMenuItem>`],
    ['<SidebarMenuButton onClick={handleBackClick}>', '<SidebarMenuButton className="hoh-side__action" aria-label={gt("Back")} tooltip={gt("Back")} onClick={handleBackClick}>'],
    ['            <span>\n              <T>Back</T>', '            <span data-hoh-rail-label="">\n              <T>Back</T>'],
    [`      <SidebarProviderUpdatePill />
      <SidebarUpdateArchitectureWarning />`, `      <div className="contents" data-hoh-hide-in-rail="">
        <SidebarProviderUpdatePill />
        <SidebarUpdateArchitectureWarning />
      </div>`],
  ], `import { SidebarToggle as HohSidebarToggle } from ${JSON.stringify(SIDEBAR_TOGGLE)};
import { pages as hohSidebarPages } from ${JSON.stringify(SIDEBAR_PAGES)};
import { SidebarUpdateButton as HohSidebarUpdateButton } from ${JSON.stringify(update)};
import { APP_VERSION } from "~/branding";
`);
}

function composerWhisper(code: string): string {
  return anchorPatch('ChatComposer.tsx', code, [[
    'import { useEnvironmentSpeechInput } from "../../speech/useEnvironmentSpeechInput";',
    `import { useHohComposerSpeechInput as useEnvironmentSpeechInput } from ${JSON.stringify(WHISPER_SPEECH_HOOK)};`,
  ], [
    '            {speechInput.preview ? (',
    `            {speechInput.whisperError && (
              <p className="mx-3 mb-2 text-xs text-destructive sm:mx-4">{speechInput.whisperError}</p>
            )}

            {speechInput.preview ? (`,
  ]]);
}

function textFieldWhisper(code: string): string {
  return anchorPatch('useTextFieldSpeech.tsx', code, [[
    'import { useEnvironmentSpeechInput } from "./useEnvironmentSpeechInput";',
    `import { useHohComposerSpeechInput as useEnvironmentSpeechInput } from ${JSON.stringify(WHISPER_SPEECH_HOOK)};`,
  ], [
    '      {speech.preview ? (',
    `      {speech.whisperError && speech.state.phase !== "error" ? (
        <p role="status" className="order-first w-full text-xs text-muted-foreground">
          {speech.whisperError}
        </p>
      ) : null}
      {speech.preview ? (`,
  ]]);
}

function composerSecret(code: string): string {
  const action = resolve(import.meta.dirname, 'hoh-screens/ChatSecretAction.tsx');
  return anchorPatch('ChatComposer.tsx', code, [[
    '                    {speechInput.available ? (',
    `                    {canOperateThread && !projectSelectionRequired && !noProviderAvailable &&
                      pendingUserInputs.length === 0 && !isEditingQueuedMessage && !dictationTakesFooter ? (
                      <HohChatSecretAction
                        key={attachmentTargetKey}
                        onInsert={(path) => {
                          if (!composerMountedRef.current || attachmentTargetKeyRef.current !== attachmentTargetKey) return false;
                          const prefix = promptRef.current.trim() ? "\\n\\n" : "";
                          return insertComposerTextAtEndStable(prefix +
                            "Use the temporary secret file at " + JSON.stringify(path) +
                            " for this task. Keep its contents out of command output and chat.");
                        }}
                      />
                    ) : null}
                    {speechInput.available ? (`,
  ]], `import { ChatSecretAction as HohChatSecretAction } from ${JSON.stringify(action)};\n`);
}

function composerSearchErrors(code: string): string {
  return anchorPatch('useComposerMenuItems.ts', code, [[
    '  return { items, isLoading, emptyState };',
    '  return { items, isLoading, emptyState, searchError: composerTriggerKind === "path" && !workspaceEntries.isPending ? workspaceEntries.error : null, retrySearch: workspaceEntries.refresh };',
  ]]);
}

function composerSearchErrorsInMenu(code: string): string {
  const searchFailure = resolve(import.meta.dirname, 'hoh-screens/ComposerSearchFailure.tsx');
  return anchorPatch('ComposerCommandMenu.tsx', code, [
    [
      '  onSelect: (item: ComposerCommandItem) => void;\n}) {',
      '  onSelect: (item: ComposerCommandItem) => void;\n  searchError?: unknown;\n  onRetrySearch?: () => void;\n}) {',
    ],
    [
      '        {props.items.length > 0 ? (',
      `        {props.triggerKind === "path" && props.searchError != null ? (
          <HohComposerSearchFailure error={props.searchError} onRetry={props.onRetrySearch} />
        ) : null}
        {props.items.length > 0 ? (`,
    ],
    [
      '        ) : (\n          <div className="px-5 pt-3.5 pb-7">',
      '        ) : props.searchError != null ? null : (\n          <div className="px-5 pt-3.5 pb-7">',
    ],
  ], `import { ComposerSearchFailure as HohComposerSearchFailure } from ${JSON.stringify(searchFailure)};\n`);
}

function composerSearchErrorsInComposer(code: string): string {
  return anchorPatch('ChatComposer.tsx', code, [
    [
      '    emptyState: composerMenuEmptyState,\n  } = useComposerMenuItems({',
      '    emptyState: composerMenuEmptyState,\n    searchError: composerMenuSearchError,\n    retrySearch: retryComposerMenuSearch,\n  } = useComposerMenuItems({',
    ],
    [
      '                    emptyStateText={composerMenuEmptyState}\n                    activeItemId=',
      '                    emptyStateText={composerMenuEmptyState}\n                    searchError={composerMenuSearchError}\n                    onRetrySearch={retryComposerMenuSearch}\n                    activeItemId=',
    ],
  ]);
}

function diffPanelGitReadRecovery(code: string): string {
  return anchorPatch('DiffPanel.tsx', code, [
    [
      '  const branchCommitsQuery = useEnvironmentQuery(',
      `  const gitReadError = isGitSelection
    ? branchDiffPreview.error ?? gitStatusQuery.error
    : gitStatusQuery.error;
  const retryGitRead = () => {
    gitStatusQuery.refresh();
    if (isGitSelection) branchDiffPreview.refresh();
  };
  const branchCommitsQuery = useEnvironmentQuery(`,
    ],
    [
      '      ) : !isGitRepo && !toolCallSelection ? (',
      `      ) : gitReadError && isGitSelection ? (
        <div role="alert" className="flex flex-1 flex-col items-center justify-center gap-3 px-5 text-center text-xs">
          <p className="text-destructive">{gt("Git data could not be refreshed: {error}", { error: gitReadError })}</p>
          <Button type="button" size="sm" variant="secondary" onClick={retryGitRead}>
            <T>Retry</T>
          </Button>
        </div>
      ) : !isGitRepo && !toolCallSelection ? (`,
    ],
  ]);
}

function gitActionsClearStaleStatus(code: string): string {
  return anchorPatch('GitActionsControl.tsx', code, [[
    '  const { data: gitStatus, error: gitStatusError } = gitStatusQuery;',
    `  const { data: lastGitStatus, error: gitStatusError } = gitStatusQuery;
  const gitStatus = gitStatusError ? null : lastGitStatus;`,
  ], [
    '  const canChangeThreadBranch = canWriteSourceControl && (isLocalDraftThread || canOperateThread);',
    '  const canChangeThreadBranch = false;',
  ], [
    '  const sourceControlScope = { environmentId: activeEnvironmentId, cwd: gitCwd };',
    '  const sourceControlScope = { environmentId: activeEnvironmentId, cwd: gitCwd, ...(activeServerThread ? { threadId: activeServerThread.id } : {}) };',
  ], [
    '  const hasPrimaryRemote = gitStatus?.hasPrimaryRemote ?? false;',
    '  const hasPrimaryRemote = gitStatus?.hasPushRemote ?? gitStatus?.hasPrimaryRemote ?? false;',
  ], [
    '    messages,\n  );\n  const quickAction = resolveQuickAction(\n    gitStatusForActions,\n    isGitActionRunning,\n    isDefaultRef,\n    hasPrimaryRemote,\n    messages,\n  );',
    `    messages,
  ).filter(item => item.id !== "pr").map(item => item.id === "push"
    ? { ...item, disabled: isGitActionRunning || gitStatusForActions?.refName == null || (gitStatusForActions?.behindCount ?? 0) > 0 }
    : item);
  const isDiverged = gitStatusForActions?.hasUpstream === true
    && gitStatusForActions.aheadCount > 0 && gitStatusForActions.behindCount > 0;
  const canPull = gitStatusForActions?.hasUpstream === true && gitStatusForActions.refName !== null
    && gitStatusForActions.hasPushRemote !== false && !isDiverged;
  const quickAction: ReturnType<typeof resolveQuickAction> = !isGitActionRunning && gitStatusForActions?.hasWorkingTreeChanges
    ? { kind: "run_action", action: "commit", label: gt("Commit"), disabled: false }
    : isDiverged
      ? resolveQuickAction(gitStatusForActions, isGitActionRunning, isDefaultRef, hasPrimaryRemote, messages)
      : !isGitActionRunning && canPull
        ? { kind: "run_pull", label: gt("Pull"), disabled: false }
        : !isGitActionRunning && hasPrimaryRemote && gitStatusForActions?.refName
          ? { kind: "run_action", action: "push", label: gt("Push"), disabled: false }
          : resolveQuickAction(null, isGitActionRunning, false, false, messages);`,
  ], [
    '  const runQuickAction = () => {\n    if (quickAction.kind === "open_publish") {\n      setIsPublishDialogOpen(true);\n      return;\n    }\n    if (quickAction.kind === "run_pull") {\n      void (async () => {',
    '  const runPull = () => {\n      void (async () => {',
  ], [
    '      })();\n      return;\n    }\n    if (quickAction.kind === "show_hint") {',
    `      })();
  };
  const runQuickAction = () => {
    if (quickAction.kind === "run_pull") {
      runPull();
      return;
    }
    if (quickAction.action === "commit") {
      setExcludedFiles(new Set());
      setIsEditingFiles(false);
      setIsCommitDialogOpen(true);
      return;
    }
    if (quickAction.kind === "show_hint") {`,
  ], [
    '  const canPublishRepository =\n    canWriteSourceControl && isRepo && gitStatusForActions !== null && !hasPrimaryRemote;',
    '  const canPublishRepository = false;',
  ], [
    '    <>\n      {gitActionMenuItems.map((item) => {',
    `    <>
      {canPull ? (
        <MenuItem disabled={!canWriteSourceControl || isGitActionRunning} onClick={runPull}>
          <CloudDownloadIcon />
          <MenuItemLabel><T>Pull</T></MenuItemLabel>
        </MenuItem>
      ) : null}
      {gitActionMenuItems.map((item) => {`,
  ], [
    '"Review and confirm your commit. Leave the message blank to auto-generate one."',
    '"Review the files and enter a commit message."',
  ], [
    '<T>Commit message (optional)</T>',
    '<T>Commit message</T>',
  ], [
    'placeholder={gt("Leave empty to auto-generate")}',
    'placeholder={gt("Describe your changes")}',
  ], [
    '            <Button\n              variant="outline"\n              size="sm"\n              disabled={!canChangeThreadBranch || noneSelected}\n              onClick={runDialogActionOnNewBranch}\n            >\n              <T>Commit on new branch</T>\n            </Button>\n',
    '',
  ], [
    'disabled={!canWriteSourceControl || noneSelected}',
    'disabled={!canWriteSourceControl || noneSelected || !dialogCommitMessage.trim()}',
  ], [
    '      ...(!allSelected ? { filePaths: selectedFiles.map((f) => f.path) } : {}),\n    }).then(restoreDialogCommitMessageOnFailure(commitMessage));',
    '      filePaths: selectedFiles.flatMap(file => file.previousPath ? [file.previousPath, file.path] : [file.path]),\n    }).then(restoreDialogCommitMessageOnFailure(commitMessage));',
  ], [
    '{showActions ? (\n        <PublishRepositoryDialog',
    '{canPublishRepository ? (\n        <PublishRepositoryDialog',
  ], [
    '            <DialogDescription>{pendingDefaultBranchActionCopy?.description}</DialogDescription>\n            {featureBranchUnavailableReason && (\n              <p className="text-xs text-muted-foreground">{featureBranchUnavailableReason}</p>\n            )}',
    `            <DialogDescription>{pendingDefaultBranchAction ? gt('Atelier will push local commits on "{branch}" to its configured Git remote.', { branch: pendingDefaultBranchAction.branchName }) : null}</DialogDescription>`,
  ], [
    '            <Button\n              className="w-full max-w-full sm:w-auto"\n              size="sm-multiline"\n              onClick={() => continuePendingDefaultBranchAction(true)}\n              disabled={!canChangeThreadBranch || featureBranchUnavailableReason !== null}\n            >\n              <T>Check out feature branch & continue</T>\n            </Button>\n',
    '',
  ]]);
}

function localTerminalViews(code: string): string {
  return anchorPatch('PersistentThreadTerminals.tsx', code, [
    [
      '          terminalIds={canOperateTerminal ? terminalUiState.terminalIds : serverOrderedTerminalIds}',
      `          terminalIds={canOperateTerminal
            ? threadRef.environmentId === "hoh-local"
              ? terminalUiState.terminalIds.filter((id) => terminalLabelsById.has(id))
              : terminalUiState.terminalIds
            : serverOrderedTerminalIds}`,
    ], [
      '    const worktreePathForLaunch =\n      launchContext !== null ? launchContext.worktreePath : summary.worktreePath;',
      `    const terminalLaunchContext = threadRef.environmentId === "hoh-local" ? null : launchContext;
    const worktreePathForLaunch = terminalLaunchContext !== null ? terminalLaunchContext.worktreePath : summary.worktreePath;`,
    ], [
      '      cwd: launchContext?.cwd ?? summary.cwd,',
      '      cwd: terminalLaunchContext?.cwd ?? summary.cwd,',
    ], [
      '  for (const terminalId of surface.terminalIds) {',
      `  const terminalIds = threadRef.environmentId === "hoh-local"
    ? surface.terminalIds.filter((id) => knownTerminalSessions?.some((session) => session.target.terminalId === id))
    : surface.terminalIds;
  for (const terminalId of terminalIds) {`,
    ], [
      '    const terminalWorktreePath = resolveTerminalWorktreePath({\n      launchContext,',
      `    const terminalLaunchContext = threadRef.environmentId === "hoh-local" && summary ? null : launchContext;
    const terminalWorktreePath = resolveTerminalWorktreePath({
      launchContext: terminalLaunchContext,`,
    ], [
      '        launchContext?.cwd ??\n        summary?.cwd ??',
      '        terminalLaunchContext?.cwd ??\n        summary?.cwd ??',
    ], [
      '      terminalIds={surface.terminalIds}',
      '      terminalIds={terminalIds}',
    ], [
      '          terminalIds: surface.terminalIds,',
      '          terminalIds,',
    ],
  ]);
}

function projectActionTerminal(code: string): string {
  const adapter = resolve(UI, 'src/t3-entry/project-actions.ts');
  return anchorPatch('useChatTerminalActions.ts', code, [
    [
      '  const hasReachedSplitLimit =',
      `  const hasTerminalSession = (id: string) => environmentId !== "hoh-local" || activeServerOrderedTerminalIds.includes(id);
  const hasReachedSplitLimit =`,
    ], [
      '    if (nextOpen && hasTerminalWriteAccess() && terminalUiState.terminalIds.length === 0) {',
      '    if (nextOpen && hasTerminalWriteAccess() && !terminalUiState.terminalIds.some(hasTerminalSession)) {',
    ], [
      '    if (!activeThreadRef || hasReachedSplitLimit) return;',
      `    if (!activeThreadRef) return;
    // Start the first shell in an empty restored drawer with the usual New action.
    if (environmentId === "hoh-local" && !activeTerminalGroup?.terminalIds.some(hasTerminalSession)) {
      createNewTerminal();
      return;
    }
    if (hasReachedSplitLimit) return;`,
    ], [
      '      activeRightPanelSurface.terminalIds.length >= MAX_TERMINALS_PER_GROUP',
      '      activeRightPanelSurface.terminalIds.filter(hasTerminalSession).length >= MAX_TERMINALS_PER_GROUP',
    ], [
      '        requestClosePanelTerminal(activeRightPanelSurface.activeTerminalId);',
      '        if (hasTerminalSession(activeRightPanelSurface.activeTerminalId)) requestClosePanelTerminal(activeRightPanelSurface.activeTerminalId);',
    ], [
      '      if (terminalUiState.terminalOpen) requestCloseTerminal(terminalUiState.activeTerminalId);',
      '      if (terminalUiState.terminalOpen && hasTerminalSession(terminalUiState.activeTerminalId)) requestCloseTerminal(terminalUiState.activeTerminalId);',
    ], [
      '    if (!hasTerminalWriteAccess() || !activeThreadId || !activeProject || !activeThread) return;',
      `    const localActions = options === undefined ? readProjectActions(environmentId) : undefined;
    if ((!localActions && !hasTerminalWriteAccess()) || !activeThreadId || !activeProject || !activeThread) return;`,
    ], [
      '    const targetCwd = options?.cwd ?? gitCwd ?? activeProject.workspaceRoot;',
      `    if (localActions) {
      try {
        const run = await localActions.run(activeThreadId, activeProject.id, script.id);
        if (run) {
          window.dispatchEvent(new Event(PROJECT_ACTION_STARTED));
          toastManager.add({
            type: "success",
            title: m(msg("Project action started")),
            description: m(msg("Open Chat details to see its output.")),
          });
        }
      } catch (error) {
        toastManager.add({
          type: "error", title: m(msg("Could not run project action")),
          description: projectActionError(error),
        });
      }
      return;
    }
    const targetCwd = options?.cwd ?? gitCwd ?? activeProject.workspaceRoot;`,
    ],
  ], `import { PROJECT_ACTION_STARTED, projectActionError, readProjectActions } from ${JSON.stringify(adapter)};\n`);
}

function manualProjectActionEditor(code: string): string {
  return anchorPatch('projectScriptEditor.tsx', code, [
    [
      '            <div className="space-y-1.5">\n              <Label htmlFor="script-preview-url">',
      '            {environmentId !== "hoh-local" ? <>\n            <div className="space-y-1.5">\n              <Label htmlFor="script-preview-url">',
    ], [
      '            {validationError && <p className="text-sm text-destructive">{validationError}</p>}',
      '            </> : null}\n            {validationError && <p className="text-sm text-destructive">{validationError}</p>}',
    ],
  ]);
}

function projectFolderChange(code: string): string {
  const component = resolve(UI, 'src/t3-entry/hoh-screens/ChangeProjectFolder.tsx');
  const actions = resolve(UI, 'src/t3-entry/project-actions.ts');
  const projectIcon = resolve(UI, 'src/hoh-host/project-icon.ts');
  return anchorPatch('ProjectSettingsPanel.tsx', code, [
    [
      'import { ProjectActionsSettings } from "./ProjectActionsSettings";',
      `import { ProjectActionsSettings } from "./ProjectActionsSettings";
import { readProjectActions } from ${JSON.stringify(actions)};
import { readProjectFaviconPath } from ${JSON.stringify(projectIcon)};
import { ChangeProjectFolder as HohChangeProjectFolder } from ${JSON.stringify(component)};`,
    ],
    [
      '        <SettingsSection id="project-overview" title={gt("Project")} hideTitle>',
      `        <HohChangeProjectFolder
          project={filePickerProject}
          visible={isHohProject && group.memberProjects.length === 1 && canEditGroup}
        />
        <SettingsSection id="project-overview" title={gt("Project")} hideTitle>`,
    ], [
      '{!isHohProject ? <ProjectActionsSettings /> : null}',
      '{!isHohProject || (!isHohScratch && readProjectActions("hoh-local")) ? <ProjectActionsSettings /> : null}',
    ], [
      '{!isHohProject ? <ProjectDefaultsSettings category="project" /> : null}',
      '{!isHohScratch ? <ProjectDefaultsSettings category={isHohProject ? "general" : "project"} /> : null}',
    ], [
      '{!isHohProject ? <SettingsRow\n            title={gt("Project icon")}',
      '{!isHohScratch ? <SettingsRow\n            title={gt("Project icon")}',
    ], [
      '                <Button\n                  size="sm"\n                  variant="outline"\n                  type="button"\n                  aria-label={gt("Choose a project icon file")}',
      '                {!isHohProject || environmentById.get(filePickerProject.environmentId)?.serverConfig?.environment.capabilities.localProjectIcons ? <Button\n                  size="sm"\n                  variant="outline"\n                  type="button"\n                  aria-label={gt("Choose a project icon file")}',
    ], [
      '                  <T>Choose file</T>\n                </Button>',
      '                  <T>Choose file</T>\n                </Button> : null}',
    ], [
      '      <ProjectFaviconPickerDialog\n',
      '      <ProjectFaviconPickerDialog\n        {...(isHohProject ? { acceptsPath: (path: string) => !!readProjectFaviconPath(path) } : {})}\n',
    ],
  ]);
}
function chatSettings(code: string): string {
  const titleSetting = resolve(import.meta.dirname, 'hoh-screens/ChatTitles.tsx');
  const setting = resolve(import.meta.dirname, 'hoh-screens/whisper/WhisperSetting.tsx');
  return anchorPatch('SettingsPanels.tsx', code, [[
    '    <SettingsPageContainer>\n      <SettingsSection id="composer" title={gt("Composer")}>',
    `    <SettingsPageContainer>
      <HohChatTitleSetting />
      <HohWhisperSetting />
      <SettingsSection id="composer" title={gt("Composer")}>
        <SettingsRow
          serverScoped
          {...setting("prompt-suggestions-beta")}
          settingKeys={["promptSuggestionsEnabled"]}
          description={gt("Show a prediction after a Codex turn. Tab accepts it and Escape dismisses it. Each suggestion uses an extra request on your plan.")}
          control={
            <ScopedSwitch
              settingKeys={["promptSuggestionsEnabled"]}
              checked={settings.promptSuggestionsEnabled}
              onCheckedChange={(checked) => updateSettings({ promptSuggestionsEnabled: Boolean(checked) })}
              aria-label={gt("Suggest next prompt")}
            />
          }
        />`,
  ]], `import { ChatTitleSetting as HohChatTitleSetting } from ${JSON.stringify(titleSetting)};\nimport { WhisperSettingsLink as HohWhisperSetting } from ${JSON.stringify(setting)};\n`);
}

function localSettingsRoute(code: string, panel: string, original: string, replacement: string): string {
  return anchorPatch(panel + ' route', code, [[
    `import { ${panel} } from "../components/settings/${original}";`,
    `import { ${panel} } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens', replacement))};`,
  ]]);
}

function fullAccessComposer(code: string): string {
  return anchorPatch('ChatComposer.tsx', code, [
    // LAN cannot change permissions. A locally restored draft or the list of
    // modes for new chats must not mask Full access on an existing host chat.
    ['  const compatibleRuntimeMode = piNeedsFullAccess',
      '  const compatibleRuntimeMode = document.documentElement.dataset.atelierLan ? runtimeMode : piNeedsFullAccess'],
    ['compatibleRuntimeModeOptions={compatibleRuntimeModeOptions}',
      `compatibleRuntimeModeOptions={document.documentElement.dataset.atelierLan
        ? resolveRuntimeModeOptions([runtimeMode], undefined, m).map(option => ({
            ...option, disabledReason: gt("Change permissions on the host."),
          }))
        : compatibleRuntimeModeOptions}`],
    ['// Pi requires an explicit choice of Full access, even when it is the only supported mode.',
      '// Pi and Kimi require explicit Full access, even when it is the only supported mode.'],
    ['selectedProviderEntry?.snapshot.driver === "pi" &&',
      '(selectedProviderEntry?.snapshot.driver === "pi" || selectedProviderEntry?.snapshot.driver === "kimi") &&'],
    ['gt("Choose Full access in the composer to use Pi Agent.")',
      'gt("Choose Full access in the composer to use {provider}.", { provider: selectedProviderEntry?.snapshot.displayName })'],
    ['onProviderModelSelect={onProviderModelSelect}', `onProviderModelSelect={(instanceId, model, options) => {
        if (routeKind === "draft" && (instanceId === "pi" || instanceId === "kimi")) {
          setComposerDraftInteractionMode(composerDraftTarget, "default");
        }
        onProviderModelSelect(instanceId, model, options);
      }}`],
  ]).replaceAll('piNeedsFullAccess', 'needsExplicitFullAccess');
}

function claudeSkillsStatus(code: string): string {
  return anchorPatch('ChatComposer.tsx', code, [
    ['  const selectedProviderSkills = selectedProviderStatus',
      `  const selectedSkillsError = selectedProviderStatus?.workspaceSnapshots?.find((snapshot) => snapshot.cwd === gitCwd)?.skillsError;
  const selectedProviderSkills = selectedProviderStatus`],
    ['      <ComposerBanner.Dock>',
      `      {selectedSkillsError ? (
        <div role="status" className="flex items-center justify-between gap-3 rounded-md border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
          <span>{gt(selectedSkillsError)}</span>
          <Button type="button" size="xs" variant="outline" onClick={refreshWorkspaceSnapshotOnTyping}>{gt("Retry")}</Button>
        </div>
      ) : null}
      <ComposerBanner.Dock>`],
  ]);
}

function atelierProviderContract(code: string): string {
  return anchorPatch('contracts/server.ts', code, [
    ['  skills: Schema.Array(ServerProviderSkill),', '  skills: Schema.Array(ServerProviderSkill),\n  skillsError: Schema.optional(TrimmedNonEmptyString),'],
    ['  supportsConversationRollback: Schema.optional(Schema.Boolean),', '  supportsConversationRollback: Schema.optional(Schema.Boolean),\n  supportsFreshContext: Schema.optional(Schema.Boolean),'],
  ]);
}

function providerAttachmentPreflight(code: string): string {
  const logic = resolve(import.meta.dirname, 'hoh-screens/provider-preflight.logic.mjs');
  return anchorPatch('ChatComposer.tsx', code, [
    ['  const attachmentBlockReason =\n', '  const baseAttachmentBlockReason =\n'],
    ['  const noProviderAvailable =\n', `  const attachmentBlockReason = providerAttachmentPreflightError(
    selectedProviderEntry?.snapshot.driver,
    composerImages,
  )
    ? gt("Pi Agent accepts up to 4.5 MiB of images per message. Remove or resize an image before sending.")
    : baseAttachmentBlockReason;
  const noProviderAvailable =
`],
  ], `import { providerAttachmentPreflightError } from ${JSON.stringify(logic)};\n`);
}

function firstChatSetupAction(code: string): string {
  return anchorPatch('ChatComposer.tsx', code, [
    ['  const showProviderUnavailable = noProviderAvailable && !providerCatalogPending;',
      `  const showProviderUnavailable = noProviderAvailable && !providerCatalogPending;
  const setupRequired = environmentId === HOH_ENVIRONMENT_ID
    && routeKind === "draft" && showProviderUnavailable && !threadHasStarted(activeThread);
  const openNewChatProviderSetup = () => {
    void navigate({ to: "/settings/providers", search: { environmentId } });
  };`],
    ['  const collapsedComposerPrimaryActionLabel = showResumeAction',
      '  const collapsedComposerPrimaryActionLabel = setupRequired\n    ? gt("Set up an agent")\n    : showResumeAction'],
    ['className="flex size-8 shrink-0 items-center justify-center rounded-full bg-message-action text-message-action-foreground hover:bg-message-action-hover disabled:opacity-64"\n                    disabled={collapsedComposerPrimaryActionDisabled}',
      `className={cn(
                      "flex h-8 shrink-0 items-center justify-center rounded-full bg-message-action text-message-action-foreground hover:bg-message-action-hover disabled:opacity-64",
                      setupRequired ? "px-3 text-xs" : "w-8",
                    )}
                    disabled={!setupRequired && collapsedComposerPrimaryActionDisabled}`],
    ['                      if (showResumeAction) onResume();',
      '                      if (setupRequired) openNewChatProviderSetup();\n                      else if (showResumeAction) onResume();'],
    ['                    {showResumeAction ? (\n                      <PlayIcon',
      '                    {setupRequired ? gt("Set up an agent") : showResumeAction ? (\n                      <PlayIcon'],
    ['                    {composerControls}\n                  </div>\n                  <ComposerFooterPrimaryActions',
      `                    {setupRequired ? null : composerControls}
                  </div>
                  {setupRequired ? (
                    <Button type="button" className="shrink-0" size="sm" onClick={openNewChatProviderSetup}>
                      {gt("Set up an agent")}
                    </Button>
                  ) : <ComposerFooterPrimaryActions`],
    ['                  </ComposerFooterPrimaryActions>\n                </div>',
      '                  </ComposerFooterPrimaryActions>}\n                </div>'],
    ['                      !restingControlsVisible && "invisible",\n                    )}\n                  >\n                    {composerControls}',
      '                      !restingControlsVisible && "invisible",\n                    )}\n                  >\n                    {setupRequired ? null : composerControls}'],
  ], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(UI, 'src/hoh-host/config.ts'))};\n`);
}

function kimiProviderClient(code: string): string {
  const logo = resolve(UI, 'src/screens/shared/kimiCodeLogo.ts');
  return anchorPatch('providerClients.ts', code, [[
    '  piClient,\n',
    `  piClient,
  {
    driverKind: ProviderDriverKind.make("kimi"),
    label: "Kimi Code",
    icon: { ...kimiCodeLogo, fill: { light: "#1269cd", dark: "#75b7ff" } },
    settingsSchema: Schema.Struct({}),
  },
`,
  ]], `import * as Schema from "effect/Schema";\nimport { kimiCodeLogo } from ${JSON.stringify(logo)};\n`);
}

function kimiUsageBanner(code: string): string {
  const errors = resolve(HOST, 'errors.ts');
  const usageButton = resolve(UI, 'src/t3-entry/hoh-screens/KimiUsageButton.tsx');
  return anchorPatch('UsageLimitRecoveryBanner.tsx', code, [
    ['  resetAt: string | null;', '  resetAt: string | null;\n  failureMessage?: string | null;'],
    ['  // The server refuses recovery changes while a request is pending.', `  if (errorCode === KIMI_USAGE_LIMIT_CODE) {
    return {
      id: \`usage-limit-recovery:\${runId}\`,
      variant: "warning",
      group: "environment",
      icon: <ProviderInstanceIcon driverKind={ProviderDriverKind.make("kimi")} displayName="Kimi Code" iconClassName="size-4" />,
      title: props.failureMessage ?? resolve(msg("Kimi Code usage limit reached")),
      description: resetAt
        ? resolve(msg("Resets {time}", {
            time: formatUpcomingTimestamp(resetAt, timestampFormat, undefined, undefined, resolve),
          }))
        : resolve(msg("Check your quota in Kimi before retrying.")),
      actions: <KimiUsageButton />,
    };
  }
  // The server refuses recovery changes while a request is pending.`],
  ], `import { ProviderDriverKind } from "@t3tools/contracts";
import { ProviderInstanceIcon } from "./ProviderInstanceIcon";
import { KIMI_USAGE_LIMIT_CODE } from ${JSON.stringify(errors)};
import { KimiUsageButton } from ${JSON.stringify(usageButton)};
`);
}

/** Recover clipboard images hidden by WebKitGTK before the usual T3 paste handling. */
function composerPaste(code: string): string {
  const pastedImage = resolve(UI, 'src/t3-entry/pastedImage.ts');
  return anchorPatch('ChatComposer.tsx', code, [
    ['    if (pastedContext) return;', `    if (pastedContext) return;
    // WebKitGTK can expose HTML or other formats while hiding the clipboard image itself.
    if (window.__TAURI_INTERNALS__ && navigator.platform.startsWith("Linux") &&
        event.nativeEvent.isTrusted && activeThreadId &&
        !bypassAutoAttachment && files.length === 0 && !plainText) {
      const draftKey = attachmentTargetKeyRef.current;
      pendingDraftWork.begin(draftKey);
      void readHohPastedImage().then((file) => {
        if (file && composerMountedRef.current && attachmentTargetKeyRef.current === draftKey) {
          return addComposerAttachments([file]);
        }
      }).catch((error: unknown) => {
        if (composerMountedRef.current && attachmentTargetKeyRef.current === draftKey) {
          setThreadError(activeThreadId, typeof error === "string" ? error : "Could not paste the image.");
        }
      }).finally(() => pendingDraftWork.end(draftKey));
      return;
    }`],
  ], `import { readPastedImage as readHohPastedImage } from ${JSON.stringify(pastedImage)};\n`);
}
function editorPaste(code: string): string {
  return anchorPatch('ComposerPromptEditorTiptap.tsx', code, [
    ['            clipboardData.files.length > 0 &&\n            (literalText || !readPastedComposerContext(clipboardData)?.records.length)', '            clipboardData.files.length > 0 &&\n            !readPastedPlainText(clipboardData) &&\n            (literalText || !readPastedComposerContext(clipboardData)?.records.length)'],
    ['          if (!pastedText) return false;\n          event.preventDefault();', '          if (!pastedText) return false;'],
    ['          if (isInCodeBlock(view)) {\n            const { from, to } = view.state.selection;', '          if (isInCodeBlock(view)) {\n            event.preventDefault();\n            const { from, to } = view.state.selection;'],
    ['          ) {\n            view.dispatch(\n              markAsClipboardEdit(\n                view.state.tr.insertText(pastedText, pasteFrom, pasteTo),', '          ) {\n            event.preventDefault();\n            view.dispatch(\n              markAsClipboardEdit(\n                view.state.tr.insertText(pastedText, pasteFrom, pasteTo),'],
    ['          if (editorInstance) {\n            const $paste = view.state.selection.$from;', '          if (!editorInstance) return false;\n          {\n            event.preventDefault();\n            const $paste = view.state.selection.$from;'],
  ]);
}

function localVideoPreview(code: string): string {
  const video = resolve(UI, 'src/t3-entry/preview/local-video.ts');
  return anchorPatch('ExpandedImagePreview.tsx', code, [
    ['  let src: string;', `  const localVideo = media.access === "environment" && kind === "video" && input.threadRef
      ? await readLocalVideoUrl(input.threadRef, media.resource.path, media.mimeType)
      : null;

  let src: string;`],
    ['  if (media.access === "direct") {', '  if (localVideo !== null) {\n    src = localVideo;\n  } else if (media.access === "direct") {'],
    ['        name,\n        ...(kind === "video"', '        name,\n        ...(localVideo !== null ? { ownsSrc: true, mimeType: media.mimeType } : {}),\n        ...(kind === "video"'],
  ], `import { readLocalVideoUrl } from ${JSON.stringify(video)};\n`);
}

function localVideoLifetime(code: string): string {
  return anchorPatch('ChatMarkdown.tsx', code, [
    ['  const closeLocalMediaPreview = () => setLocalMedia(null);', `  const localMediaItem = localMediaPreview?.images[localMediaPreview.index];
  const ownedLocalMediaUrl = localMediaItem?.ownsSrc ? localMediaItem.src : null;
  useEffect(() => {
    if (ownedLocalMediaUrl) return () => URL.revokeObjectURL(ownedLocalMediaUrl);
  }, [ownedLocalMediaUrl]);
  const closeLocalMediaPreview = () => setLocalMedia(null);`],
    ['        if (preview && mediaRequestId.current === requestId) {\n          const selected = preview.images[preview.index];', `        if (preview) {
          const selected = preview.images[preview.index];
          if (mediaRequestId.current !== requestId) {
            if (selected?.ownsSrc && selected.src) URL.revokeObjectURL(selected.src);
            return;
          }`],
  ]);
}

/** Local HTML links open in chat. Marked assistant links place the visual above the reply. */
function markdownHtml(code: string): string {
  const preview = resolve(UI, 'src/t3-entry/preview/HtmlDocument.tsx');
  const config = resolve(HOST, 'config.ts');
  const visuals = resolve(UI, 'src/t3-entry/preview/html-visual-replies.ts');
  return anchorPatch('ChatMarkdown.tsx', code, [
    ['    useChatMarkdownState({ text, inline, ...props });', '    useChatMarkdownState({ text, inline, renderInsights, ...props });'],
    ['  isStreaming = false,\n  skills', '  isStreaming = false,\n  renderInsights = false,\n  skills'],
    ['  const fileLinkChip = (', `  const htmlPreviewThread = !inline && isTauri() && /^(Linux|Mac)/.test(navigator.platform) &&
    threadRef?.environmentId === HOH_ENVIRONMENT_ID ? threadRef : undefined;
  const showHtmlVisuals = htmlPreviewThread !== undefined && renderInsights && !isStreaming;
  const fileLinkChip = (`],
    ['    mediaSource?: string,\n  ) => {', '    mediaSource?: string,\n    htmlPlacement: "link" | "source" | "visual" = "link",\n  ) => {'],
    ['    return (\n      <MarkdownFileLink\n        environmentId={environmentId}', `    const renderChip = (onPreviewHtml?: () => void, onOpenSource?: () => void) => (
      <MarkdownFileLink
        onPreviewHtml={onPreviewHtml}
        environmentId={environmentId}`],
    ['        onOpenInPanel={(path) => openFileInPanel(fileLinkMeta, path)}',
     '        onOpenInPanel={onOpenSource ? () => onOpenSource() : (path) => openFileInPanel(fileLinkMeta, path)}'],
    ['      />\n    );\n  };\n\n  const componentState = {', `      />
    );
    if (htmlPlacement !== "source" && htmlPreviewThread !== undefined &&
        fileLinkMeta.line === undefined && /[.]html?$/i.test(fileLinkMeta.filePath)) {
      return <HohHtmlDocument key={htmlPreviewThread.threadId + ":" + fileLinkMeta.filePath}
        sessionId={htmlPreviewThread.threadId} path={fileLinkMeta.filePath} title={fileLinkMeta.basename}
        autoOpen={htmlPlacement === "visual"}
        openSource={panelPath ? () => openFileInPanel(fileLinkMeta, panelPath) : undefined}
        file={htmlPlacement === "link" ? renderChip : undefined} />;
    }
    return htmlPlacement === "visual" ? null : renderChip();
  };

  const componentState = {
    showHtmlVisuals,`],
    ['      fileLinkChip,\n      renderContextReference,', '      fileLinkChip,\n      showHtmlVisuals,\n      renderContextReference,'],
    ['    if (!fileLinkMeta) {\n      const faviconHost', `    if (node?.data?.hohHtmlVisual === true) {
      return fileLinkMeta ? fileLinkChip(fileLinkMeta, "", normalizedHref, "visual") : null;
    }
    if (!fileLinkMeta) {
      const faviconHost`],
    ['    const chip = fileLinkChip(fileLinkMeta, copyMarkdown, normalizedHref);',
      '    const chip = fileLinkChip(fileLinkMeta, copyMarkdown, normalizedHref, showHtmlVisuals && _title === "hoh-preview" ? "source" : "link");'],
    ['const MarkdownSource = memo(', `const HOH_VISUAL_REHYPE_PLUGINS = [...CHAT_MARKDOWN_RENDER_REHYPE_PLUGINS, rehypeHtmlVisualReplies];
const HOH_LITERAL_VISUAL_REHYPE_PLUGINS = [...CHAT_MARKDOWN_LITERAL_HTML_REHYPE_PLUGINS, rehypeHtmlVisualReplies];

const MarkdownSource = memo(`],
    ['              parseRawHtml\n                ? CHAT_MARKDOWN_RENDER_REHYPE_PLUGINS\n                : CHAT_MARKDOWN_LITERAL_HTML_REHYPE_PLUGINS',
      `              componentState.showHtmlVisuals
                ? (parseRawHtml ? HOH_VISUAL_REHYPE_PLUGINS : HOH_LITERAL_VISUAL_REHYPE_PLUGINS)
                : (parseRawHtml ? CHAT_MARKDOWN_RENDER_REHYPE_PLUGINS : CHAT_MARKDOWN_LITERAL_HTML_REHYPE_PLUGINS)`],
    ['  const searchProjectEntries = useAtomQueryRunner(projectEnvironment.searchEntries, {',
      '  const clipboardSearchRegistry = useContext(RegistryContext);\n  const searchProjectEntries = useAtomQueryRunner(projectEnvironment.searchEntries, {'],
    ['  const findWorkspaceFileMatch = async (fileLinkMeta: MarkdownFileLinkMeta, refreshSearch = false) => {', `  const findWorkspaceFileMatch = async (fileLinkMeta: MarkdownFileLinkMeta, refreshSearch = false, signal?: AbortSignal) => {
    signal?.throwIfAborted();`],
    [`    const searchRoot = async (root: string) => {
      const rootQuery = workspaceLinkLookupQuery(workspaceRelativePath, root);
      if (rootQuery === null) return { root, entries: [] };
      const result = await (refreshSearch ? retrySearchProjectEntries : searchProjectEntries)({
        environmentId,
        input: {
          cwd: root,
          query: rootQuery,
          limit: WORKSPACE_BASENAME_LOOKUP_LIMIT,
          kind: "file",
        },
      });
      if (result._tag !== "Success") throw squashAtomCommandFailure(result);
      return { root, entries: result.value.entries };
    };`, `    const searchRoot = async (root: string) => {
      signal?.throwIfAborted();
      const rootQuery = workspaceLinkLookupQuery(workspaceRelativePath, root);
      if (rootQuery === null) return { root, entries: [] };
      const target = {
        environmentId,
        input: {
          cwd: root,
          query: rootQuery,
          limit: WORKSPACE_BASENAME_LOOKUP_LIMIT,
          kind: "file" as const,
        },
      };
      const search = async () => {
        const result = await (refreshSearch ? retrySearchProjectEntries : searchProjectEntries)(target);
        if (result._tag !== "Success") throw squashAtomCommandFailure(result);
        return { root, entries: result.value.entries };
      };
      if (!signal) return search();

      const key = JSON.stringify([environmentId, root]);
      let previous = clipboardWorkspaceScans.get(key);
      while (previous !== undefined) {
        const queryAtom = projectEnvironment.searchEntries(target);
        const node = clipboardSearchRegistry.getNodes().get(queryAtom.initialValueTarget ?? queryAtom);
        const cached = node?.currentState() === "valid" ? node.valueOption() : undefined;
        const result = cached?._tag === "Some" ? cached.value : undefined;
        // Match the 15-second searchEntries freshness window.
        if (result?._tag === "Success" && !result.waiting && Date.now() - result.timestamp < 15_000) {
          return { root, entries: result.value.entries };
        }
        await previous.catch(() => undefined);
        signal.throwIfAborted();
        previous = clipboardWorkspaceScans.get(key);
      }
      const scan = search();
      clipboardWorkspaceScans.set(key, scan);
      try {
        return await scan;
      } finally {
        clipboardWorkspaceScans.delete(key);
      }
    };`],
    ['    const own = await searchRoot(cwd);', `    const own = await searchRoot(cwd);
    signal?.throwIfAborted();`],
    ['    if (projectMatch !== null || agentRoots.length === 0) return projectMatch;', `    signal?.throwIfAborted();
    if (projectMatch !== null || agentRoots.length === 0) return projectMatch;`],
    ['    const resolveHostPath = () =>', '    const resolveHostPath = (signal?: AbortSignal) =>'],
    ['        findWorkspaceMatch: () => findWorkspaceFileMatch(fileLinkMeta),',
      '        findWorkspaceMatch: () => findWorkspaceFileMatch(fileLinkMeta, false, signal),'],
    ['        resolveCopyPaths={async () =>\n          markdownFileCopyPaths(fileLinkMeta, await resolveHostPath(), cwd)',
      '        resolveCopyPaths={async (signal) =>\n          markdownFileCopyPaths(fileLinkMeta, await resolveHostPath(signal), cwd)'],
  ], 'import { isTauri } from "@tauri-apps/api/core";\n'
    + `import { HtmlDocument as HohHtmlDocument } from ${JSON.stringify(preview)};\n`
    + `import { rehypeHtmlVisualReplies } from ${JSON.stringify(visuals)};\n`
    + `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(config)};\n`
    + 'import { RegistryContext } from "@effect/atom-react";\n'
    + 'import { useContext } from "react";\n'
    + 'const clipboardWorkspaceScans = new Map<string, Promise<unknown>>();\n');
}

function externalMarkdownImage(code: string): string {
  const component = resolve(UI, 'src/t3-entry/preview/ExternalImageApproval.tsx');
  const config = resolve(HOST, 'config.ts');
  const visuals = resolve(UI, 'src/t3-entry/preview/html-visual-replies.ts');
  return anchorPatch('ChatMarkdownMedia.tsx', code, [[
    '  const refreshAssetUrl = useAssetUrlRefresh(props.environmentId, resource);',
    `  const refreshAssetUrl = useAssetUrlRefresh(props.environmentId, resource);
  const resourceKey = JSON.stringify([props.environmentId, resource]);
  const [approved, setApproved] = useState<{ key: string; url: string } | null>(null);
  const approvedSrc = approved?.key === resourceKey ? approved.url : undefined;
  if (props.environmentId === HOH_ENVIRONMENT_ID && isTauri() && externalImageApproval() &&
      resource._tag === "media-file" && resource.path.startsWith("/") &&
      props.kind !== "video" && approvedSrc === undefined &&
      assetUrl._tag === "Failure" && assetUrl.detail?.includes("outside this conversation's project")) {
    return <ExternalImageApproval key={resourceKey} threadId={resource.threadId} path={resource.path}
      alt={props.alt} copyMarkdown={props.copyMarkdown} onConfirmed={async () => {
        const url = await refreshAssetUrl();
        if (url !== null) setApproved({ key: resourceKey, url });
      }} />;
  }`,
  ], [
    '  const src =\n    assetUrl._tag === "Success"',
    '  const src =\n    approvedSrc ?? (assetUrl._tag === "Success"',
  ], [
    '        : fallbackSrc + (props.srcFragment ?? "");',
    '        : fallbackSrc + (props.srcFragment ?? ""));',
  ], [
    'sourceFailed={assetUrl._tag === "Failure" && fallbackSrc === undefined}',
    'sourceFailed={approvedSrc === undefined && assetUrl._tag === "Failure" && fallbackSrc === undefined}',
  ], [
    'sourceFailed={assetUrl._tag === "Failure" && fallbackSrc === undefined}',
    'sourceFailed={approvedSrc === undefined && assetUrl._tag === "Failure" && fallbackSrc === undefined}',
  ]], 'import { isTauri } from "@tauri-apps/api/core";\n'
    + `import { ExternalImageApproval, externalImageApproval } from ${JSON.stringify(component)};\n`
    + `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(config)};\n`);
}

function markdownFileLink(code: string): string {
  const video = resolve(UI, 'src/t3-entry/preview/local-video.ts');
  return anchorPatch('MarkdownFileLink.tsx', code, [
    ['  onOpenInPanel:', '  onPreviewHtml?: (() => void) | undefined;\n  onOpenInPanel:'],
    ['  onOpenInPanel,', '  onPreviewHtml,\n  onOpenInPanel,'],
    ['  resolveCopyPaths: () =>', '  resolveCopyPaths: (signal?: AbortSignal) =>'],
    ['  const handleOpenInFilePreview = () => {', `  const handleOpenInFilePreview = () => {
    if (onOpenMedia && supportsLocalVideoPreview(environmentId) && videoMimeType({ name: iconPath, mimeType: "" })) {
      onOpenMedia();
      return;
    }`],
    ['          hasPrimaryAction ? (', '          hasPrimaryAction || onPreviewHtml ? ('],
    ['                if (useBrowserPrimaryAction) {', `                if (onPreviewHtml) {
                  onPreviewHtml();
                  return;
                }
                if (useBrowserPrimaryAction) {`],
    ['    previous.onOpenInPanel === next.onOpenInPanel &&',
      '    previous.onPreviewHtml === next.onPreviewHtml &&\n    previous.onOpenInPanel === next.onOpenInPanel &&'],
    ['  const handleCopy = (resolveValue: () => Promise<string>, title: string) => {', `  const handleCopy = (
    resolveValue: (() => Promise<string>) | { path: string } | { error: unknown },
    title: string,
  ) => {`],
    ['    if (typeof window === "undefined" || !navigator.clipboard?.writeText) {', `    if (typeof resolveValue !== "function") {
      const request = ++latestNativePathCopy;
      if ("error" in resolveValue) {
        reportCopyFailure(resolveValue.error);
      } else {
        void invoke<void>("copy_file_path", {
          path: formatFilePathForClipboard(resolveValue.path, targetPath),
        }).then(() => {
          if (request !== latestNativePathCopy) return;
          toastManager.add(stackedThreadToast({
            type: "success",
            title: title === "Relative path" ? gt("Copied relative path") : gt("Copied full path"),
          }));
        }).catch((error: unknown) => {
          if (request === latestNativePathCopy) reportCopyFailure(error);
        });
      }
      return;
    }
    if (typeof window === "undefined" || !navigator.clipboard?.writeText) {`],
    ['    void Promise.all([write, value]).catch((error) => {', `    void Promise.all([write, value]).then(() => {
      toastManager.add(stackedThreadToast({
        type: "success",
        title: title === "Relative path" ? gt("Copied relative path") : gt("Copied full path"),
      }));
    }).catch(reportCopyFailure);

    function reportCopyFailure(error: unknown) {`],
    ['    });\n  };\n\n  const showFileContextMenu', '    }\n  };\n\n  const showFileContextMenu'],
    ['          title: failureTitle,\n          description: error instanceof Error ? error.message : gt("An error occurred."),', `          title: failureTitle,
          description:
            typeof error === "string" ? error : error instanceof Error ? error.message : gt("An error occurred."),`],
    ['    try {\n      const copyItems', `    const nativeCopy: {
      lookupController: AbortController;
      result?: { paths: Awaited<ReturnType<typeof resolveCopyPaths>> } | { error: unknown };
    } | undefined = isTauri() && navigator.platform.startsWith("Linux")
      ? { lookupController: new AbortController() }
      : undefined;

    try {
      const copyItems`],
    ['      const clicked = await api.contextMenu.show(', `      if (nativeCopy) {
        cancelPendingNativeFileMenu?.();
        const request = new AbortController();
        const cancelMenu = () => {
          nativeCopy.lookupController.abort();
          request.abort();
        };
        cancelPendingNativeFileMenu = cancelMenu;
        const capture = { capture: true, signal: request.signal };
        window.addEventListener("blur", cancelMenu, { signal: request.signal });
        window.addEventListener("pointerdown", cancelMenu, capture);
        window.addEventListener("contextmenu", cancelMenu, capture);
        window.addEventListener("focusin", cancelMenu, capture);
        window.addEventListener("keydown", (event) => {
          if (
            event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey
          ) return;
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
          } else if (event.key !== "Tab") {
            return;
          }
          cancelMenu();
        }, capture);
        let timeout: number | undefined;
        const deadline = new Promise<void>((resolve) => {
          timeout = window.setTimeout(resolve, 150);
          request.signal.addEventListener("abort", () => resolve(), { once: true });
        });
        const lookup = (async () => {
          try {
            nativeCopy.result = { paths: await resolveCopyPaths(nativeCopy.lookupController.signal) };
          } catch (error) {
            nativeCopy.result = { error };
          }
        })();
        await Promise.race([lookup, deadline]);
        window.clearTimeout(timeout);
        const canceled = request.signal.aborted;
        request.abort();
        if (cancelPendingNativeFileMenu === cancelMenu) cancelPendingNativeFileMenu = undefined;
        if (canceled || !document.hasFocus()) return;
      }
      const clicked = await api.contextMenu.show(`],
    [`        handleCopy(
          () =>
            resolveCopyPaths().then((paths) =>
              clicked === "copy-relative" ? paths.relativePath : paths.fullPath,
            ),
          clicked === "copy-relative" ? "Relative path" : "Full path",
        );`, `        const relative = clicked === "copy-relative";
        const pathKey = relative ? "relativePath" : "fullPath";
        handleCopy(
          nativeCopy === undefined
            ? () => resolveCopyPaths().then((paths) => paths[pathKey])
            : nativeCopy.result === undefined
              ? { error: gt("The file path is still being resolved. Try copying it again.") }
              : "error" in nativeCopy.result
                ? nativeCopy.result
                : { path: nativeCopy.result.paths[pathKey] },
          relative ? "Relative path" : "Full path",
        );`],
    ['        { operation: "show-file-context-menu", target: targetPath },\n        cause,\n      );\n    }',
      `        { operation: "show-file-context-menu", target: targetPath },
        cause,
      );
    } finally {
      nativeCopy?.lookupController.abort();
    }`],
  ], 'import { invoke, isTauri } from "@tauri-apps/api/core";\n'
    + 'import { videoMimeType } from "@t3tools/shared/video";\n'
    + `import { supportsLocalVideoPreview } from ${JSON.stringify(video)};\n`
    + 'let latestNativePathCopy = 0;\nlet cancelPendingNativeFileMenu: (() => void) | undefined;\n');
}

/** Keep file recovery actions inside the existing Files panel and make unavailable formats explicit. */
function filePreviewPanel(code: string): string {
  return anchorPatch('FilePreviewPanel.tsx', code, [
    ['  const isPdf = workspaceAssetStreams && relativePath !== null && isPdfPreviewFile(relativePath);',
     '  const unsupportedPdf = relativePath !== null && isPdfPreviewFile(relativePath) && !workspaceAssetStreams;\n  const isPdf = workspaceAssetStreams && relativePath !== null && isPdfPreviewFile(relativePath);'],
    ['{...(isMarkdown && file.data?.truncated ? { primaryText: gt("Open full text") } : {})}',
     '{...(unsupportedPdf ? { primaryText: gt("Open original") } : isMarkdown && file.data?.truncated ? { primaryText: gt("Open full text") } : canEditMarkdownInExternalEditor ? { primaryText: gt("Edit source") } : {})}'],
    ['      {isHtml && previewPath && attachment === undefined ? (',
     '      {unsupportedPdf && previewPath ? (\n        <div className="shrink-0 border-b px-3 py-1.5 text-2xs text-muted-foreground" role="note">\n          <T>PDF preview is unavailable for this connection. Use the file action above to open it.</T>\n        </div>\n      ) : null}\n      {isHtml && previewPath && attachment === undefined ? ('],
    ['          ) : relativePath &&\n            absolutePath &&\n            workspaceAssetStreams &&\n            (isDocument || file.readError?.failure === "binary_file") ? (',
     '          ) : relativePath && unsupportedPdf ? (\n            <div className="flex min-h-0 flex-1 items-center justify-center px-6 text-center text-xs text-muted-foreground"><T>PDF preview is unavailable for this connection. Use the file action above to open it.</T></div>\n          ) : relativePath &&\n            absolutePath &&\n            workspaceAssetStreams &&\n            (isDocument || file.readError?.failure === "binary_file") ? ('],

  ]);
}

function markdownHtmlMarker(code: string): string {
  return anchorPatch('markdownPipeline.ts', code, [
    ['    a: [...(defaultSchema.attributes?.a ?? []), "dataPullRequestAutolink"],',
      '    a: [...(defaultSchema.attributes?.a ?? []), "dataPullRequestAutolink", ["title", "hoh-preview"]],'],
  ]);
}

function markdownRemoteImage(code: string): string {
  const remoteImage = resolve(UI, 'src/t3-entry/RemoteMarkdownImage.tsx');
  return anchorPatch('ChatMarkdown.tsx', code, [[
    '      if (kind === "video") {\n        return (\n          <ChatMarkdownVideo',
    `      if (kind === "image" && isTauri() && /^https?:/i.test(mediaSrc)) {
        return (
          <HohRemoteMarkdownImage
            key={mediaSrc}
            url={mediaSrc}
            alt={altText}
            renderImage={(src) => (
              <ChatMarkdownImage
                src={src}
                alt={altText}
                copyMarkdown={copyMarkdown}
                standalone={standalone}
                className={className}
                style={authoredSizeStyle}
                imageProps={imageProps}
                actionsSource={{ ...actionsSource, src }}
                originalUrl={originalUrl}
                onImageExpand={imageExpand}
              />
            )}
          />
        );
      }
      if (kind === "video") {
        return (
          <ChatMarkdownVideo`,
  ]], `import { RemoteMarkdownImage as HohRemoteMarkdownImage } from ${JSON.stringify(remoteImage)};\n`);
}

function markdownVisualizeReferences(code: string): string {
  const references = resolve(UI, 'src/t3-entry/preview/visualize-reference.ts');
  return anchorPatch('ChatMarkdown.tsx', code, [
    ['const INSIGHT_REMARK_PLUGINS:', 'const VISUALIZE_REMARK_PLUGINS: PluggableList = [remarkVisualizeReference];\nconst INSIGHT_REMARK_PLUGINS:'],
    ['  const blocks = streamingBlocks ?? [text];', `  const visualPlugins = renderInsights && !inline && !props.isStreaming && isTauri() &&
    text.includes(VISUALIZE_REFERENCE_START)
    ? withExtraPlugins(remarkPlugins, VISUALIZE_REMARK_PLUGINS)
    : remarkPlugins;
  const blocks = streamingBlocks ?? [text];`],
    ['            remarkPlugins={remarkPlugins}', '            remarkPlugins={visualPlugins}'],
  ], `import { remarkVisualizeReference, VISUALIZE_REFERENCE_START } from ${JSON.stringify(references)};\n`);
}

function markdownMacExternalLinks(code: string): string {
  const externalLinks = resolve(UI, 'src/t3-entry/external-links.ts');
  return anchorPatch('ChatMarkdown.tsx', code, [
    ['              if (isElectron && event.altKey) {',
      '              if ((isMacDesktop() && event.nativeEvent.isTrusted) || (isElectron && event.altKey)) {'],
    ['              mediaKindFromPath(href) !== "audio" &&',
      '              mediaKindFromPath(href) !== "audio" &&\n              !(isTauri() && mediaKindFromPath(href) === "image") &&'],
  ], `import { isMacDesktop } from ${JSON.stringify(externalLinks)};\n`);
}

/** From a clean profile, New chat invokes the same scratch action as Home. */
export function chatRouteCommands(code: string): string {
  return anchorPatch('chatRouteCommands.ts', code, [
    ['      if (!started) openCommandPalette({ open: "new-thread-in" });', `      if (!started) {
        const environmentId = scratch.scratchEnvironmentId(null);
        if (environmentId === null) openCommandPalette({ open: "new-thread-in" });
        else void scratch.startScratchThread(environmentId);
      }`],
    ['        const groups = readProjectGroups();\n        if (', `        const groups = readProjectGroups();
        if (!groups.some((group) => !group.archived)) {
          startNewLocal(event);
          return;
        }
        if (`],
  ]);
}
/** Главная без проектов — «What should we work on?» T3 (эмблема, «Add project», «Start without a project»), заголовок — приветствие с датой. */
export function noProjectsHero(code: string): string {
  return anchorPatch('NoProjectsHero.tsx', code, [
    NATIVE_TITLEBAR,
    ['<T>What should we work on?</T>', '<HohGreeting />'],
  ], TAURI_IMPORT + `import { Greeting as HohGreeting } from ${JSON.stringify(HOME_BODY)};\n`);
}

/** Модуль вместо модуля компонента T3: всё как у него, кроме названных компонентов — они ничего не рисуют. */
export function hiddenComponentModule(original: string, names: readonly string[]): string {
  return `export * from ${JSON.stringify(original)};\n`
    + names.map((name) => name === 'default'
      ? 'export default function HohHiddenComponent() { return null; }\n'
      : `export function ${name}() { return null; }\n`).join('');
}

/** Модуль вместо логики палитры команд T3: всё как у неё, только группы, которые палитра показывает
 * (filterCommandPaletteGroups), отдаются без пунктов HIDDEN_PALETTE_ITEMS и без опустевших групп. */
export function paletteFilterModule(original: string, patterns: readonly string[]): string {
  return `export * from ${JSON.stringify(original)};\n`
    + `import { filterCommandPaletteGroups as t3FilterCommandPaletteGroups } from ${JSON.stringify(original)};\n`
    + `const hidden = [${patterns.map((pattern) => `new RegExp(${JSON.stringify(pattern)})`).join(', ')}];\n`
    + `export function filterCommandPaletteGroups(...args) {\n`
    + `  return t3FilterCommandPaletteGroups(...args)\n`
    + `    .map((group) => ({ ...group, items: group.items.filter((item) => !hidden.some((pattern) => pattern.test(item.value))) }))\n`
    + `    .filter((group) => group.items.length > 0);\n}\n`;
}

const PALETTE_LOGIC = 'components/CommandPalette.logic.ts';

/** Имена файлов скрытых компонентов: по ним импорт сверяется, прежде чем его разрешать полностью. */
const HIDDEN_COMPONENT_NAMES = new Set(Object.keys(HIDDEN_COMPONENTS).map((file) => basename(file, '.tsx')));

const ROUTE_PREFIX = '\0hoh-hidden-route:';
const SCHEDULE_ROUTE = '\0hoh-schedule-route';
const COMPONENT_PREFIX = '\0hoh-hidden-component:';
const PALETTE_MODULE = '\0hoh-palette-filter';
const VIRTUAL_HOST = 'virtual:hoh-host';
const VIRTUAL_T3_MAIN = 'virtual:t3-main';
const DESKTOP_UPDATE_READY = `import { DesktopUpdateReady } from ${JSON.stringify(resolve(UI, 'src/t3-entry/DesktopUpdateReady.tsx'))};\n`;

function hohT3(): Plugin {
  let routerStoragePatched = false;
  return {
    name: 'hoh-t3-entry',
    enforce: 'pre',
    async resolveId(source, importer) {
      // Хост HoH (u3): ui/src/hoh-host/{index,tauri}.ts; пока его нет — заглушка с теми же именами.
      if (source === VIRTUAL_HOST) return existsSync(resolve(HOST, 'index.ts')) ? HOST_MODULE : HOST_STUB;
      if (source === VIRTUAL_T3_MAIN) return resolve(T3_WEB, 'main.tsx');
      if (!importer?.startsWith(T3_BASE)) return null;
      const route = /(?:^|\/)routes\/([^/]+?)(?:\.tsx)?$/.exec(source)?.[1];
      if (route === '_chat.settings.scheduled-tasks') return SCHEDULE_ROUTE;
      if (route && route in HIDDEN_ROUTES) return ROUTE_PREFIX + route;
      // Логика палитры: импорт из кода T3 ведёт на обёртку (из самой обёртки — на настоящий файл).
      if (basename(source, '.ts') === 'CommandPalette.logic') {
        const resolved = await this.resolve(source, importer, { skipSelf: true });
        return resolved?.id === resolve(T3_WEB, PALETTE_LOGIC) ? PALETTE_MODULE : null;
      }
      // Скрытый компонент: импорт из кода T3 ведёт на модуль-замену (из самой замены — на настоящий файл).
      if (!HIDDEN_COMPONENT_NAMES.has(basename(source, '.tsx'))) return null;
      const resolved = await this.resolve(source, importer, { skipSelf: true });
      const file = resolved?.id.startsWith(T3_WEB + '/') ? resolved.id.slice(T3_WEB.length + 1) : null;
      if (file === 'components/chat/ComposerSpeechButton.tsx' &&
          (importer === resolve(T3_WEB, 'components/chat/ChatComposer.tsx') ||
            importer === resolve(T3_WEB, 'speech/useTextFieldSpeech.tsx'))) {
        return resolved?.id;
      }
      return file && file in HIDDEN_COMPONENTS ? COMPONENT_PREFIX + file : null;
    },
    load(id) {
      if (id === PALETTE_MODULE) return paletteFilterModule(resolve(T3_WEB, PALETTE_LOGIC), HIDDEN_PALETTE_ITEMS);
      if (id.startsWith(COMPONENT_PREFIX)) {
        const file = id.slice(COMPONENT_PREFIX.length);
        return hiddenComponentModule(resolve(T3_WEB, file), HIDDEN_COMPONENTS[file]!);
      }
      if (id === HOST_MODULE) {
        return `export { installHohHost } from ${JSON.stringify(resolve(HOST, 'index.ts'))};\n`
          + `export { installLanClient } from ${JSON.stringify(resolve(HOST, 'lan.ts'))};\n`
          + `export { tauriEngine } from ${JSON.stringify(resolve(HOST, 'tauri.ts'))};\n`;
      }
      if (id === SCHEDULE_ROUTE) {
        const page = resolve(UI, 'src/t3-entry/ScheduleManager.tsx');
        return `import { createFileRoute } from "@tanstack/react-router";\n`
          + `import { ScheduleManager } from ${JSON.stringify(page)};\n`
          + `export const Route = createFileRoute("/_chat/settings/scheduled-tasks")({ component: ScheduleManager });\n`;
      }
      if (!id.startsWith(ROUTE_PREFIX)) return null;
      const file = id.slice(ROUTE_PREFIX.length);
      if (file === '_chat.settings.diagnostics' || file === '_chat.settings.storage' || file === '_chat.settings.maintenance') {
        const page = file.endsWith('diagnostics') ? 'DiagnosticsPage' : 'StorageTransferPage';
        return `import { createFileRoute } from "@tanstack/react-router";\n`
          + `import { ${page} } from ${JSON.stringify(resolve(UI, 'src/t3-entry/LocalDataPages.tsx'))};\n`
          + `export const Route = createFileRoute(${JSON.stringify(routeId(file))})({ component: ${page} });\n`;
      }
      return hiddenRouteModule(file, HIDDEN_ROUTES[file]!);
    },
    transform(code, id) {
      // Router's unused sessionStorage cache can stall WebKitGTK during startup.
      if (id.replaceAll('\\', '/').includes('/@tanstack/router-core/dist/esm/scroll-restoration.js')) {
        const patched = deferRouterScrollStorage(code);
        routerStoragePatched = true;
        return { code: patched, map: null };
      }
      // The home screen is maintained on another line; keep its chat wording until that change lands.
      if (id === HOME_BODY) return { code: code.replace('Answer in the thread', 'Answer in the chat'), map: null };
      if (id === resolve(T3_WEB, 'components/settings/settingsSearch.ts')) return { code: settingsNavFilter(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/V2ItemInspector.tsx')) return { code: backgroundJobControls(code), map: null };
      if (id === resolve(T3_WEB, 'routeTree.gen.ts')) {
        return {
          code: anchorPatch('routeTree.gen.ts', settingsRouteTree(code), [
            ['  ChatSettingsRoute: ChatSettingsRouteWithChildren,', '  ChatSettingsRoute: ChatSettingsRouteWithChildren,\n  ChatUsageRoute: ChatUsageRoute,'],
          ]),
          map: null,
        };
      }
      if (id === resolve(T3_BASE, 'contracts/usage.ts')) return {
        code: anchorPatch('usage.ts', code, [['  "pi",\n', '  "pi",\n  "kimi",\n']]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'hooks/useSettings.ts')) return {
        code: localSettingsSaveFailureOverlay(code),
        map: null,
      };
      if (id === resolve(T3_WEB, 'remoteOpen.ts')) return {
        code: anchorPatch('remoteOpen.ts', code, [[
          '        hostEnvironmentId: get(hostEnvironmentIdAtom),',
          `        hostEnvironmentId: entry.target?._tag === "PrimaryConnectionTarget" &&
          entry.target.environmentId === HOH_ENVIRONMENT_ID &&
          entry.target.httpBaseUrl.replace(/\\/$/, "") === ${JSON.stringify(HOH_HTTP_URL)}
          ? HOH_ENVIRONMENT_ID : get(hostEnvironmentIdAtom),`,
        ]], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/settings/CodexSetupSection.tsx')) return {
        code: codexSetupSectionOverlay(code, resolve(import.meta.dirname, 'codex-setup-auth.ts')),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/settings/CodexSetupSection.logic.ts')) return {
        code: codexSetupLogicOverlay(code, resolve(import.meta.dirname, 'codex-setup-auth.ts')),
        map: null,
      };
      if (id === resolve(T3_WEB, 'routes/__root.tsx')) return {
        code: anchorPatch('__root.tsx', code, [[
          'import { FirstRunGate } from "../components/onboarding/FirstRunGate";',
          `import { FirstRunGate } from ${JSON.stringify(resolve(UI, 'src/t3-entry/EngineAwareFirstRunGate.tsx'))};`,
        ], [
          '      <ThemeEditorHost />',
          '      <WindowStorageWarning />\n      <ThemeEditorHost />',
        ]], `import { WindowStorageWarning } from ${JSON.stringify(resolve(UI, 'src/t3-entry/WindowStorageWarning.tsx'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/usage/usageProviders.ts')) return {
        code: anchorPatch('usageProviders.ts', code, [[
          '  pi: {\n',
          `  kimi: {
    label: "Kimi Code",
    color: "#75b7ff",
    driverKind: ProviderDriverKind.make("kimi"),
  },
  pi: {
`,
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/usage/UsagePage.tsx')) {
        const refreshStart = code.indexOf('  const refreshLimits = (automatic = false) =>');
        const refreshEnd = code.indexOf('  const onUsageKeyDown =', refreshStart);
        if (refreshStart < 0 || refreshEnd < 0) throw new Error('UsagePage.tsx: missing limits refresh');
        return {
          code: anchorPatch('UsagePage.tsx', code, [
            ['import { UsageLimitsSection } from "./UsageLimits";', `import { UsageLimitsSection } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/UsagePage.tsx'))};`],
            [code.slice(refreshStart, refreshEnd), '  const refreshLimits = async () => { setLimitsNow(Date.now()); };\n'],
            ['{metric === "cost"\n                ? formatUsd(merged.costUsd, locale)', '{metric === "cost"\n                ? (merged.costQuality.unpricedShare === 1 ? gt("Unavailable") : formatUsd(merged.costUsd, locale))'],
          ]),
          map: null,
        };
      }
      if (id === resolve(T3_WEB, 'components/CommandPalette.tsx')) return { code: commandPalettePicker(code), map: null };
      if (id === resolve(T3_WEB, 'components/promptLinks/copyPromptLink.ts')) return {
        code: anchorPatch('copyPromptLink.ts', code, [
          ['  buildNewThreadLink,\n', ''],
          ['import { configuredHostedAppUrl } from "~/hostedPairing";\n', ''],
          ['  return buildNewThreadLink({ prompt: trimmed, ...context, origin: configuredHostedAppUrl() });',
            '  return atelierPromptLink({ prompt: trimmed, ...context });'],
        ], `import { atelierPromptLink } from ${JSON.stringify(resolve(UI, 'src/t3-entry/local-prompt-links.ts'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/promptLinks/NewThreadLinkView.tsx')) return {
        code: anchorPatch('NewThreadLinkView.tsx', code, [[
          'T3 Code could not open a new chat.', 'Atelier could not open a new chat.',
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/settings/ProviderSettingsPanel.tsx')) return { code: providerSettingsPanel(code), map: null };
      if (id === resolve(T3_WEB, 'components/settings/SettingsPanels.tsx')) return {
        code: anchorPatch('SettingsPanels.tsx', chatSettings(code), [[
          'export function GeneralSettingsPanel() {',
          `export function GeneralSettingsPanel() {`,
        ], [
          '  return (\n    <SettingsPageContainer>\n      <SettingsSection id="notifications"',
          `  return (\n    <SettingsPageContainer>\n      <LanAccessSettings />\n      {!lanAddress() && <HohModelConnection />}\n      <SettingsSection id="notifications"`,
        ]], `import { ModelConnectionSettings as HohModelConnection } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/ModelConnectionSettings.tsx'))};\n`
          + `import { LanAccessSettings, lanAddress } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/LanAccessSettings.tsx'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/KeybindingsConfigWarning.tsx')) return { code: keybindingConfigWarning(code), map: null };
      if (id === resolve(T3_WEB, 'components/settings/KeybindingsSettings.tsx')) return { code: keybindingSettings(code), map: null };
      if (id === resolve(T3_WEB, 'routes/_chat.settings.threads.tsx')) return {
        code: localSettingsRoute(code, 'ThreadsSettingsPanel', 'SettingsPanels', 'ThreadSettings.tsx'),
        map: null,
      };
      if (id === resolve(T3_WEB, 'routes/_chat.settings.voice.tsx')) return {
        code: localSettingsRoute(code, 'VoiceSettingsPanel', 'VoiceSettingsPanel', 'VoiceSettings.tsx'),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/settings/SettingsScopeSentence.tsx')) return {
        code: anchorPatch('SettingsScopeSentence.tsx', code, [[
          '  "/settings/about",',
          '  "/settings/about",\n  "/settings/threads",\n  "/settings/voice",',
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/settings/ArchivedThreadsPanel.tsx')) return {
        code: archivedThreadDeleteOverlay(code),
        map: null,
      };
      if (id === resolve(T3_WEB, 'hooks/useThreadActionMenu.ts')) return {
        code: threadExportOverlay(damagedThreadQuarantineOverlay(code)),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/threadActionMenu.logic.ts')) return { code: threadActionMenuArchiveExportOverlay(code), map: null };
      if (id === resolve(T3_BASE, 'client-runtime/threadReference.ts')) return { code: threadReferenceLinkLabels(code), map: null };
      if (id === resolve(T3_WEB, 'lib/copyThreadReference.ts')) return { code: copyThreadLinkFailureLabels(code), map: null };
      if (id === resolve(T3_WEB, 'localApi.ts')) {
        const externalLinks = resolve(UI, 'src/t3-entry/external-links.ts');
        return {
          code: anchorPatch('localApi.ts', code, [[
            '        window.open(url, "_blank", "noopener,noreferrer");',
            '        if (isMacDesktop()) return openExternalLink(url);\n        window.open(url, "_blank", "noopener,noreferrer");',
          ]], `import { isMacDesktop, openExternalLink } from ${JSON.stringify(externalLinks)};\n`),
          map: null,
        };
      }
      if (id === resolve(T3_WEB, 'keybindings.ts')) return {
        code: anchorPatch('keybindings.ts', code, [[
          '    ...options?.context,\n  };',
          '    ...options?.context,\n    ...(isTauri() ? { isWeb: false, isDesktop: true } : {}),\n  };',
        ]], 'import { isTauri } from "@tauri-apps/api/core";\n'),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/settings/ProviderModelsSection.tsx')) return {
        code: anchorPatch('ProviderModelsSection.tsx', code, [[
          '{driverKind !== "antigravity" && !isAdding ? (',
          '{canManageCustomModels && driverKind !== "antigravity" && !isAdding ? (',
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/settings/ThemePreviewCircles.tsx')) return { code: themeCards(code), map: null };
      if (id === resolve(T3_WEB, 'components/settings/ThemeSettings.tsx')) return { code: themeSettings(code), map: null };
      if (id === resolve(T3_WEB, 'components/settings/ThemeImportDialog.tsx')) return { code: themeImportDialog(code), map: null };
      if (id === resolve(T3_WEB, 'components/settings/SettingsGroup.tsx')) return {
        code: anchorPatch('SettingsGroup.tsx', code, [[
          '"rounded-xl border border-border/60 bg-card/40 shadow-xs/5"',
          '"hoh-settings-group rounded-xl border border-border/60 bg-card/40 shadow-xs/5"',
        ]]),
        map: null,
      };
      if (id === resolve(T3_BASE, 'shared/themePalettes.ts')) return { code: themePalettes(code), map: null };
      if (id === resolve(T3_BASE, 'client-runtime/secretRequest.ts')) return {
        code: anchorPatch('secretRequest.ts', code, [[
          "Kept out of chat, in a private file this agent's commands can read for 24 hours",
          'The agent’s commands can read the private file during this turn, for up to 5 minutes.',
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'providerModels.ts')) return {
        code: anchorPatch('providerModels.ts', code, [['  "acpRegistry",\n', '  "acpRegistry",\n  "kimi",\n']]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'modelSelection.ts')) return {
        code: anchorPatch('modelSelection.ts', code, [
          [
            '  if (isRuntimeModelDefaultAlias(provider, slug)) return options;',
            `  if (provider === "kimi" && slug === "default" && !hiddenModels.includes(slug) && !options.some((option) => option.slug === slug)) {
    return [...options, { slug, name: "Kimi Code default", isCustom: false }];
  }
  if (isRuntimeModelDefaultAlias(provider, slug)) return options;`,
          ],
          [
            '  if (!entry) return null;\n  const options = getAppModelOptionsForInstance(',
            `  if (!entry) return null;
  if (entry.driverKind === "kimi" && resolutionOptions?.preserveUnavailableSelection) {
    const slug = normalizeCustomModelSlug(selectedModel);
    if (slug) return slug;
  }
  const options = getAppModelOptionsForInstance(`,
          ],
        ]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/ProviderModelPicker.logic.ts')) return {
        code: anchorPatch('ProviderModelPicker.logic.ts', code, [[
          '  if (!entry || (entry.enabled && entry.isAvailable) || !model) return undefined;',
          '  if (!entry || !model || (entry.driverKind !== "kimi" && entry.enabled && entry.isAvailable)) return undefined;',
        ]]),
        map: null,
      };
      if (id === resolve(T3_BASE, 'contracts/server.ts')) return { code: atelierProviderContract(code), map: null };
      if (id === resolve(T3_BASE, 'contracts/assets.ts')) return { code: atelierQuestionAttachmentContract(code), map: null };
      if (id === resolve(T3_BASE, 'client-runtime/providerClients.ts')) return { code: kimiProviderClient(code), map: null };
      if (id === resolve(T3_BASE, 'client-runtime/operations/commands.ts')) return { code: kimiThreadCommands(code), map: null };
      if (id === resolve(T3_BASE, 'client-runtime/state/terminal.ts')) return {
        code: anchorPatch('state/terminal.ts', code, [[
          '    if (step.command !== "reopen") return;',
          '    if (step.command !== "reopen" || environmentId === "hoh-local") return;',
        ]]),
        map: null,
      };
      if (id === resolve(T3_BASE, 'client-runtime/state/threadCommands.ts')) return {
        code: anchorPatch('state/threadCommands.ts', code, [[
          '      execute: interruptTurn,\n      scheduler,\n      concurrency,',
          `      execute: interruptTurn,
      scheduler,
      concurrency: {
        ...concurrency,
        key: (command) => command.input.immediateStop || command.input.nativeSubagentRunId !== undefined
          ? JSON.stringify([command.environmentId, command.input.threadId, "stop"])
          : concurrency.key(command),
      },`,
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/UsageLimitRecoveryBanner.tsx')) return { code: kimiUsageBanner(code), map: null };
      if (id === resolve(T3_WEB, 'components/DiffPanel.tsx')) return { code: diffPanelGitReadRecovery(code), map: null };
      if (id === resolve(T3_WEB, 'components/GitActionsControl.tsx')) return { code: gitActionsClearStaleStatus(code), map: null };
      if (id === resolve(T3_WEB, 'components/PersistentThreadTerminals.tsx')) return { code: localTerminalViews(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/useChatTerminalActions.ts')) return { code: projectActionTerminal(code), map: null };
      if (id === resolve(T3_WEB, 'components/projectScriptEditor.tsx')) return { code: manualProjectActionEditor(code), map: null };
      if (id === resolve(T3_WEB, 'components/settings/ProjectSettingsPanel.tsx')) return { code: projectFolderChange(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/DraftHeroHeadline.tsx')) return { code: personalChatDraftFolder(draftHeroAtelierLabel(code)), map: null };
      if (id === resolve(T3_WEB, 'components/chat/useComposerMenuItems.ts')) return { code: composerSearchErrors(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/ComposerCommandMenu.tsx')) return { code: composerSearchErrorsInMenu(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/ChatComposer.tsx')) return { code: composerSearchErrorsInComposer(claudeSkillsStatus(composerSecret(composerWhisper(composerPaste(providerAttachmentPreflight(fullAccessComposer(firstChatSetupAction(code)))))))), map: null };
      if (id === resolve(T3_WEB, 'speech/useTextFieldSpeech.tsx')) return { code: textFieldWhisper(code), map: null };
      if (id === resolve(T3_WEB, 'components/ComposerPromptEditorTiptap.tsx')) return { code: editorPaste(code), map: null };
      if (id === resolve(T3_WEB, 'components/ChatMarkdown.tsx')) {
        return { code: localVideoLifetime(markdownMacExternalLinks(markdownVisualizeReferences(markdownRemoteImage(markdownHtml(code))))), map: null };
      }
      if (id === resolve(T3_WEB, 'components/chat/ChatMarkdownMedia.tsx')) return { code: externalMarkdownImage(code), map: null };
      if (id === resolve(T3_WEB, 'components/files/FilePreviewPanel.tsx')) return { code: filePreviewPanel(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/markdownImageGallery.ts')) return {
        code: anchorPatch('markdownImageGallery.ts', code, [[
          '    const item = linkedSource',
          '    const item = linkedSource && !(isTauri() && registered.src?.startsWith("blob:"))',
        ]], 'import { isTauri } from "@tauri-apps/api/core";\n'),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/ExpandedImagePreview.tsx')) return { code: localVideoPreview(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/ExpandedImageDialog.tsx')) return {
        code: anchorPatch('ExpandedImageDialog.tsx', code, [
          ['    : item.src;', '    : item.src !== null && item.ownsSrc ? item.src + (item.srcFragment ?? "") : item.src;'],
        ]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/MarkdownFileLink.tsx')) return { code: markdownFileLink(code), map: null };
      if (id === resolve(T3_BASE, 'shared/markdownPipeline.ts')) return { code: markdownHtmlMarker(code), map: null };
      if (id === resolve(T3_WEB, 'routes/_chat.index.tsx')) return { code: chatIndexHome(code), map: null };
      if (id === resolve(T3_WEB, 'threadRoutes.ts')) return {
        code: anchorPatch('threadRoutes.ts', code, [
          ['  bootstrapComplete: boolean;', '  bootstrapComplete: boolean;\n  allowArchived?: boolean;'],
          ['projection.thread.deletedAt !== null || projection.thread.archivedAt !== null', 'projection.thread.deletedAt !== null || (!input.allowArchived && projection.thread.archivedAt !== null)'],
        ]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/ThreadRouteView.tsx')) return {
        code: anchorPatch('ThreadRouteView.tsx', code, [
          ['  const offShellBlocked =\n    hidingAnywhere &&', '  const archivedLocalThread = serverThreadRef?.environmentId === HOH_ENVIRONMENT_ID && unlistedThread?.archivedAt != null;\n  const offShellBlocked =\n    !archivedLocalThread && hidingAnywhere &&'],
          ['    bootstrapComplete,\n    serverThreadExists:', '    bootstrapComplete,\n    allowArchived: archivedLocalThread,\n    serverThreadExists:'],
        ], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`), map: null,
      };
      if (id === resolve(T3_WEB, 'components/ChatView.tsx')) return {
        code: anchorPatch('ChatView.tsx', chatViewHome(code), [[
          '  const sideChatDisabledReason =\n    activeThread?.lineage.sideChat === true',
          '  const sideChatDisabledReason = sideChat.pending ? gt("Opening a side chat…") :\n    activeThread?.lineage.sideChat === true',
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/useComposerSend.ts')) return { code: atelierComposerSend(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/usePendingThreadRequests.ts')) return { code: atelierQuestionAttachments(code), map: null };
      if (id === resolve(T3_WEB, 'lib/attachmentUploadQueue.ts')) return { code: atelierQuestionAttachmentUploads(code), map: null };
      if (id === resolve(T3_BASE, 'contracts/provider.ts')) return {
        code: anchorPatch('contracts/provider.ts', code, [[
          '    return `Failed to upload feedback for chat ${this.threadId}.`;',
          '    if (this.cause instanceof Error && this.cause.name === "AtelierFeedbackError") return this.cause.message;\n    return `Failed to upload feedback for chat ${this.threadId}.`;',
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/QueuedRunsControl.tsx')) return {
        code: anchorPatch('QueuedRunsControl.tsx', code, [
          [`  const canSendRun = (freshContext: boolean) =>
    workflow?.canSendNow === true ||
    (workflow?.canPromoteToSteer === true &&
      (!freshContext || workflow.promoteSkipsCompaction === true));`, `  const supportsQueueActions = props.environmentId !== HOH_ENVIRONMENT_ID;
  const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__;
  const canSendRun = (freshContext: boolean, runId: RunId | null) =>
    !supportsQueueActions
      ? runId !== null && (workflow?.canSendNow === true && home?.canStartQueuedMessage(props.threadId, runId) === true
        || !freshContext && activeRun !== null && home?.canSteerQueuedMessage(props.threadId, runId, activeRun.id) === true)
      : (workflow?.canSendNow === true ||
      (workflow?.canPromoteToSteer === true &&
        (!freshContext || workflow.promoteSkipsCompaction === true)));`],
          ['canSendRun(next.run.freshContext === true)', 'canSendRun(next.run.freshContext === true, next.run.id)'],
          ['canSendRun(item.freshContext)', 'canSendRun(item.freshContext, item.runId)'],
          ['canSendRun(freshContext) || steerInFlightRef.current', 'canSendRun(freshContext, queuedRunId) || steerInFlightRef.current'],
          ['        !latest ||\n', '        !latest ||\n        (!supportsQueueActions && home?.canEditQueuedMessage(props.threadId, latest.run.id) !== true) ||\n'],
          ['                            !item.editable ||', '                            !item.editable ||\n                            (!supportsQueueActions && home?.canEditQueuedMessage(props.threadId, item.runId) !== true) ||'],
          ['                            disabled={item.runId === null || busyRunId !== null}\n                            onClick={() => {\n                              if (item.runId !== null) void remove(item.runId);',
            '                            disabled={item.runId === null || busyRunId !== null || (!supportsQueueActions && home?.canCancelQueuedMessage(props.threadId, item.runId) !== true)}\n                            onClick={() => {\n                              if (item.runId !== null) void remove(item.runId);'],
        ], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`
          + `import type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/useQueuedRunEdit.ts')) return {
        code: anchorPatch('useQueuedRunEdit.ts', code, [[
          '      !workflow.canPromoteToSteer ||',
          '      !(environmentId === HOH_ENVIRONMENT_ID\n        ? (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__?.canSteerQueuedMessage(edited.threadId, edited.runId, workflow.activeRun.id)\n        : workflow.canPromoteToSteer) ||',
        ]], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`
          + `import type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`), map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/ChatHeader.tsx')) return {
        code: anchorPatch('ChatHeader.tsx', code, [
          ['  parentThreadLink: { threadId: ThreadId; title: string } | null;',
            '  parentThreadLink: { threadId: ThreadId; title: string } | null;\n  delegateTaskAction?: import("react").ReactNode;'],
          ['  parentThreadLink,\n  onOpenThread,', '  parentThreadLink,\n  delegateTaskAction,\n  onOpenThread,'],
          ['      {isServerThread ? <GuestShareIndicator threadRef={activeThreadRef} /> : null}',
            '      {delegateTaskAction}\n      {isServerThread ? <GuestShareIndicator threadRef={activeThreadRef} /> : null}'],
        ]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/ThreadRelationshipsControl.tsx')) return {
        code: anchorPatch('ThreadRelationshipsControl.tsx', code, [
          [
            '  const mergeTargetThreadId = resolveMergeBackTargetThreadId(projection);',
            `  const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__;
  const mergeTargetThreadId = props.environmentId === HOH_ENVIRONMENT_ID
    ? (home?.mergeBackParentId(props.threadId) as ThreadId | undefined) ?? null
    : resolveMergeBackTargetThreadId(projection);`,
          ],
          [
            '  const canMerge = mergeTargetThreadId !== null && latestMergeBackRun !== null;',
            `  const canMerge = mergeTargetThreadId !== null && latestMergeBackRun !== null &&
    (props.environmentId !== HOH_ENVIRONMENT_ID || home?.canMergeBack(props.threadId, mergeTargetThreadId, latestMergeBackRun.id) === true);`,
          ],
          [
            '    if (!latestMergeBackRun || mergeTargetThreadId === null || busyAction !== null) return;',
            '    if (!canMerge || !latestMergeBackRun || mergeTargetThreadId === null || busyAction !== null) return;',
          ],
          [
            '  const stopWorkflow = async (subagentId: string) => {',
            `  const stopManagedChild = async (childId: ThreadId, runId: string) => {
    if (stoppingId !== null || !home) return;
    setStoppingId(childId);
    try {
      await home.stopManagedChild(props.threadId, childId, runId);
    } catch {
      toastManager.add({ type: "error", title: gt("Could not stop subagent") });
    } finally {
      setStoppingId(null);
    }
  };

  const stopWorkflow = async (subagentId: string) => {`,
          ],
          [
            '    const canStop =\n      agent &&',
            `    const childRunId = node?.thread?.activeRunId;
    const managedRunId = props.environmentId === HOH_ENVIRONMENT_ID && isSubagent && !isParent && childRunId &&
      home?.canStopManagedChild(props.threadId, threadId, childRunId) ? childRunId : null;
    const canStopSubagent =
      agent &&`,
          ],
          [
            '    const trailingVisibilityClass = (workflowGroup ? canStopWorkflow : canStop)',
            '    const trailingVisibilityClass = (workflowGroup ? canStopWorkflow : canStopSubagent || managedRunId !== null)',
          ],
          [
            '        {agent ? null : (\n          <ArrowRightIcon',
            '        {agent || managedRunId !== null ? null : (\n          <ArrowRightIcon',
          ],
          [
            '        {canStop && agent ? (',
            '        {managedRunId !== null || (canStopSubagent && agent) ? (',
          ],
          [
            '                    onClick={() => void stopSubagent(threadId, agent)}',
            `                    onClick={() => {
                      if (managedRunId !== null) void stopManagedChild(threadId, managedRunId);
                      else if (agent) void stopSubagent(threadId, agent);
                    }}`,
          ],
          [
            '  const title = formatSubagentDisplayTitle(runtime.title);',
            '  const title = formatSubagentDisplayTitle(runtime.title);\n  const [reportOpen, setReportOpen] = useState(false);',
          ],
          [
            `    </li>\n  );\n}\n\n/**\n * The thread on a linked environment`,
            `      {agent.result?.trim() ? (\n        <button\n          type="button"\n          className={cn("absolute top-1 z-10 rounded-md border border-border bg-popover px-2 py-1 text-xs text-foreground shadow-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring", onStop ? "right-10" : "right-1")}\n          aria-expanded={reportOpen}\n          aria-controls={\"native-subagent-report-\" + agent.id}\n          onClick={() => setReportOpen((open) => !open)}\n        >\n          {gt("Read full report ({count} characters)", { count: agent.result.length })}\n        </button>\n      ) : null}\n      {reportOpen && agent.result?.trim() ? (\n        <pre\n          id={\"native-subagent-report-\" + agent.id}\n          role="region"\n          aria-label={gt("Full subagent report")}\n          tabIndex={0}\n          className="absolute left-0 right-0 top-full z-20 mt-1 max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-lg border border-border bg-popover p-3 text-xs text-popover-foreground shadow-lg"\n        >\n          {agent.result}\n        </pre>\n      ) : null}\n    </li>\n  );\n}\n\n/**\n * The thread on a linked environment`,
          ],
        ], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`
          + `import type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'routes/welcome.tsx')) return { code: welcomeRoute(code), map: null };
      if (id === resolve(T3_WEB, 'components/onboarding/WelcomePage.tsx')) return {
        code: anchorPatch('WelcomePage.tsx', welcomeAtelierLabels(welcomeProjectSuggestions(welcomeProviderActions(code))), [
          NATIVE_TITLEBAR,
          ['            <TelemetryNotice environmentId={environmentId} />', '            <TelemetryNotice environmentId={environmentId} />\n            <LanConnectButton />\n            <DesktopUpdateReady />'],
        ], TAURI_IMPORT + DESKTOP_UPDATE_READY
          + `import { LanConnectButton } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/LanAccessSettings.tsx'))};\n`), map: null,
      };
      if (id === resolve(T3_WEB, 'components/WorkspacePageHeader.tsx')) return {
        code: anchorPatch('WorkspacePageHeader.tsx', code, [
          ['    <header\n', '    <header\n      data-tauri-drag-region="deep"\n'],
        ]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/AppRouteModal.tsx')) return {
        code: anchorPatch('AppRouteModal.tsx', code, [
          ['            <GlobalVoiceInputIndicator />', '            {open ? <DesktopUpdateReady /> : null}\n            <GlobalVoiceInputIndicator />'],
        ], DESKTOP_UPDATE_READY), map: null,
      };
      if (id === resolve(T3_WEB, 'routes/_chat.settings.tsx')) return {
        code: anchorPatch('_chat.settings.tsx', code, [
          ['          <header className="flex h-12', '          <header data-tauri-drag-region="deep" className="flex h-12'],
        ]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/RightPanelTabs.tsx')) return {
        code: anchorPatch('RightPanelTabs.tsx', code, [
          ['        data-right-panel-tabbar\n', '        data-right-panel-tabbar\n        data-tauri-drag-region={props.mode === "inline" ? "deep" : undefined}\n'],
          ['          data-right-panel-tab-list\n', '          data-right-panel-tab-list\n          data-tauri-drag-region={tabScrollState.hasOverflow ? "false" : undefined}\n'],
          ['            icon: MessagesSquare,\n            shortcut: "S",', '            icon: props.sideChatDisabledReason === gt("Opening a side chat…") ? LoaderCircle : MessagesSquare,\n            shortcut: "S",'],
          ['            icon: MessagesSquare,\n            shortcut: "S",', '            icon: props.sideChatDisabledReason === gt("Opening a side chat…") ? LoaderCircle : MessagesSquare,\n            shortcut: "S",'],
        ], 'import { LoaderCircle } from "lucide-react";\n'), map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/ThreadDetailsPanel.tsx')) return {
        code: anchorPatch('ThreadDetailsPanel.tsx', code, [[
          'export function ThreadDetailsPanel(props: ThreadDetailsPanelProps) {',
          `export function ThreadDetailsPanel(props: ThreadDetailsPanelProps) {
  const gt = useGT();
  const actionsAvailable = props.projectId !== "hoh-project" && props.activeProjectScripts !== undefined
    && projectionActionsAvailable(props.environmentId);
  const fileScripts = useT3ProjectFileScripts(props.environmentId, actionsAvailable ? props.gitCwd : null);`,
        ], [
          '  const goalItem = projection?.turnItems.find((item) => item.type === "user_message");\n  const goal = goalItem?.type === "user_message" ? goalItem.text.trim() : "";',
          '  const goal = projection?.thread.goal ?? null;\n  const firstRequest = projection?.turnItems.find((item) => item.type === "user_message");',
        ], [
          '{goal || (plan && plan.kind === "proposed_plan" && plan.markdown) ? <ThreadDetailsSection headingId="chat-details-goal-heading" title="Goal and plan">\n          {goal ? row("Goal", goal) : null}\n          {plan && plan.kind === "proposed_plan" && plan.markdown ? row("Plan", plan.markdown) : null}',
          '{goal || firstRequest?.type === "user_message" || (plan && plan.kind === "proposed_plan" && plan.markdown) ? <ThreadDetailsSection headingId="chat-details-goal-heading" title="Goal and plan">\n          {goal ? row("Goal", goal.objective) : null}\n          {goal ? row("Goal status", goal.status) : null}\n          {firstRequest?.type === "user_message" ? row("First request", firstRequest.text.trim()) : null}\n          {plan && plan.kind === "proposed_plan" && plan.markdown ? row("Plan", plan.markdown) : null}',
        ], [
          '      {() => <div className="group/details-items">',
          `      {() => <div className="group/details-items">
        {actionsAvailable ? <ThreadDetailsSection headingId="chat-details-actions-heading" title={gt("Project actions")}>
          {projection?.thread.localWorktree?.state !== "removed" ? <ProjectScriptsControl
            environmentId={props.environmentId} displayMode="panel"
            scripts={props.activeProjectScripts ?? []} fileScripts={fileScripts}
            preferredScriptId={props.preferredScriptId}
            onRunScript={props.onRunProjectScript} onAddScript={props.onAddProjectScript}
            onUpdateScript={props.onUpdateProjectScript} onDeleteScript={props.onDeleteProjectScript}
          /> : null}
          <ProjectActionOutput key={props.threadId} environmentId={props.environmentId} threadId={props.threadId} />
        </ThreadDetailsSection> : null}
        {props.worktreePath ? <ThreadDetailsSection headingId="chat-details-worktree-heading" title="Worktree">
          {(!props.localGitWrite || projection?.thread.localWorktree?.state === "removed") && projection?.thread.branch ? row("Branch", projection.thread.branch) : null}
          <div className="select-text break-all px-2.5 py-1 text-xs text-muted-foreground">{props.worktreePath}</div>
          {projection?.thread.localWorktree?.state === "removed" ? row(gt("Status"), gt("Worktree removed")) : null}
          {props.localGitWrite && projection?.thread.localWorktree?.state === "managed" ? (
            <RemoveThreadWorktree environmentId={props.environmentId} threadId={props.threadId}
              projectRoot={projection.thread.localWorktree.projectRoot} path={props.worktreePath} />
          ) : null}
        </ThreadDetailsSection> : null}
        {props.isServerThread && props.isGitRepo && props.localGitWrite ? (
          <BranchToolbarBranchSelector
            displayMode="panel"
            environmentId={props.environmentId}
            threadId={props.threadId}
            effectiveEnvModeOverride={props.envMode}
            envLocked={props.envLocked}
            startFromOrigin={props.startFromOrigin}
            onStartFromOriginChange={props.onStartFromOriginChange}
          />
        ) : null}
        {props.isServerThread ? (
          <ThreadRelationshipsPanel
            environmentId={props.environmentId} threadId={props.threadId}
            showLineage={false} showSideChats
          />
        ) : null}
        {props.gitCwd && props.isGitRepo && props.onOpenChanges ? (
          <GitActionsControl
            activeThreadRef={{ environmentId: props.environmentId, threadId: props.threadId }}
            gitCwd={props.gitCwd}
            workspaceMutationId={props.workspaceMutationId}
            {...(props.draftId ? { draftId: props.draftId } : {})}
            showActions={props.localGitWrite === true}
            onOpenChanges={props.onOpenChanges}
          />
        ) : null}
        {props.showOpenInPicker && props.gitCwd && props.availableEditors.length > 0 && projection?.thread.localWorktree?.state !== "removed" ? (
          <OpenInPicker
            environmentId={props.environmentId}
            keybindings={props.keybindings}
            availableEditors={props.availableEditors}
            openInCwd={props.gitCwd}
            enableShortcut={props.openInShortcutEnabled}
            displayMode="panel"
          />
        ) : null}`,
        ], [
          '  onOpenChanges?: () => void;',
          '  onOpenChanges?: () => void;\n  localGitWrite?: boolean;',
        ]], `import { BranchToolbarBranchSelector } from "../BranchToolbarBranchSelector";
import { RemoveThreadWorktree } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/RemoveThreadWorktree.tsx'))};
import { readProjectActions as projectionActionsAvailable } from ${JSON.stringify(resolve(UI, 'src/t3-entry/project-actions.ts'))};
import { ProjectActionOutput } from ${JSON.stringify(resolve(UI, 'src/t3-entry/hoh-screens/ProjectActionOutput.tsx'))};\n`), map: null,
      };
      if (id === resolve(T3_WEB, 'components/pullRequest/LinkPullRequestDialog.tsx')) return {
        code: anchorPatch('LinkPullRequestDialog.tsx', code, [[
          '  const ownProject = pullRequestLinkProject(\n    projects.find(',
          '  const localRepository = useLocalPullRequestRepository(threadRef);\n  const ownProject = pullRequestLinkProject(\n    localRepository ?? projects.find(',
        ]], `import { useLocalPullRequestRepository } from ${JSON.stringify(resolve(UI, 'src/t3-entry/local-pull-request-repository.ts'))};\n`), map: null,
      };
      if (id === resolve(T3_WEB, 'lib/openPullRequestLink.ts')) return {
        code: anchorPatch('openPullRequestLink.ts', code, [[
          '    configLoaded: (environmentId) => serverConfigs.has(environmentId),',
          '    configLoaded: (environmentId) => {\n      const config = serverConfigs.get(environmentId);\n      return config !== undefined && config.environment.capabilities.localPullRequestLinks === undefined;\n    },',
        ]]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/pullRequest/ThreadPullRequestsPanel.tsx')) return {
        code: anchorPatch('ThreadPullRequestsPanel.tsx', code, [[
          '  const { link, depth, stack } = line;\n  const snapshot = link.snapshot;',
          '  const { link, depth, stack } = line;\n  const snapshot = link.snapshot;\n  const localLinks = useServerConfigs().get(threadRef.environmentId)?.environment.capabilities.localPullRequestLinks === true;',
        ], [
          'aria-label={gt("Waiting for host state")}',
          'aria-label={localLinks ? gt("Saved pull request link") : gt("Waiting for host state")}',
        ], [
          '  const capabilities = useServerConfigs().get(threadRef.environmentId)?.environment.capabilities;\n',
          '',
        ], [
          '  const links = visibleThreadPullRequests(thread?.pullRequests ?? []);',
          '  const capabilities = useServerConfigs().get(threadRef.environmentId)?.environment.capabilities;\n  const links = visibleThreadPullRequests(thread?.pullRequests ?? []);',
        ], [
          '    (link) => link.snapshot === null || link.snapshot.state === "open",',
          '    (link) => link.snapshot?.state === "open" || (link.snapshot === null && capabilities?.localPullRequestLinks !== true),',
        ]]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/BranchToolbarBranchSelector.tsx')) return {
        code: anchorPatch('BranchToolbarBranchSelector.tsx', code, [
          ['  const canChangeThreadBranch = canWriteSourceControl && canUpdateThreadBranch;', '  const canChangeThreadBranch = false;'],
          [
            '  const branchCwd = activeWorktreePath ?? activeProjectCwd;\n  const hasServerThread = serverThread !== null;',
            '  const hasServerThread = serverThread !== null;\n  const branchCwd = hasServerThread ? (activeWorktreePath ?? activeProjectCwd) : activeProjectCwd;',
          ],
          [
            '    currentGitBranch,\n  });\n  const [branchHold, setBranchHold]',
            '    currentGitBranch: !hasServerThread && activeWorktreePath ? null : currentGitBranch,\n  });\n  const [branchHold, setBranchHold]',
          ],
          ['input: { cwd: worktreePath, query: listedRef.name, refKind: "local", limit: 1 },', 'input: { cwd: activeProjectCwd ?? worktreePath, query: listedRef.name, refKind: "local", limit: 50 },'],
          [
            '      nextWorktreePath: isSelectingWorktreeBase\n        ? null',
            '      nextWorktreePath: hasServerThread && !refName.worktreePath\n        ? activeWorktreePath\n        : isSelectingWorktreeBase\n          ? null',
          ],
          [
            '    const selectionTarget = resolveBranchSelectionTarget({',
            `    if (hasServerThread && refName.worktreePath && refName.worktreePath !== branchCwd) return;
    const selectionTarget = hasServerThread && !refName.worktreePath
      ? { checkoutCwd: branchCwd, nextWorktreePath: latest.worktreePath, reuseExistingWorktree: false, staysInActiveCheckout: true }
      : resolveBranchSelectionTarget({`,
          ],
          [
            '    const selectedBranchName = refName.isRemote',
            '    if (!canWriteSourceControl || (!hasServerThread && activeWorktreePath)) return;\n    const selectedBranchName = refName.isRemote',
          ],
          [
            '          cwd: selectionTarget.checkoutCwd,\n          refName: refName.name,',
            '          cwd: selectionTarget.checkoutCwd,\n          refName: refName.name,\n          ...(hasServerThread ? { threadId } : {}),',
          ],
          [
            '          !canUpdateThreadBranch ||\n          (!canWriteSourceControl &&',
            `          !canUpdateThreadBranch ||
          (hasServerThread && !!refName.worktreePath && refName.worktreePath !== branchCwd) ||
          (!hasServerThread && !!activeWorktreePath && !refName.worktreePath) ||
          (!canWriteSourceControl &&`,
          ],
          [
            '    return resolveConfirmedSelectedRef(listedRef, result._tag === "Success" ? result.value : null);',
            `    const listed = result._tag === "Success" ? result.value : null;
    return resolveConfirmedSelectedRef(listedRef, listed && {
      ...listed, refs: listed.refs.map(ref => ({ ...ref, current: ref.worktreePath === worktreePath })),
    });`,
          ],
          ['      originControl={\n        isSelectingWorktreeBase\n          ? { checked: startFromOrigin, onCheckedChange: onStartFromOriginChange }\n          : undefined\n      }\n', ''],
        ]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/SideChatPane.tsx')) return {
        code: anchorPatch('SideChatPane.tsx', code, [[
          '  const bringBackBlockedReason = !canOperate',
          `  const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__;
  const bringBackBlockedReason = !canOperate`,
        ], [
          '        ? gt("Available after a finished reply.")\n        : null;',
          `        ? gt("Available after a finished reply.")
        : parentRef.environmentId === HOH_ENVIRONMENT_ID &&
            home?.canMergeBack(threadId, parentRef.threadId, mergeRun.id) !== true
          ? gt("Available after a finished reply and when the main chat has no queued work or other context to bring back.")
          : null;`,
        ]], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`
          + `import type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'hooks/useRightPanelSurfaceClose.ts')) return {
        code: anchorPatch('useRightPanelSurfaceClose.ts', code, [[
          `    if (
      surface.kind === "side-chat" &&
      readEnvironmentScope(ref.environmentId, AuthOrchestrationOperateScope) &&
      // A live shell without the side chat means it is already deleted.
      !(
        appAtomRegistry.get(environmentShell.stateValueAtom(ref.environmentId)).status === "live" &&
        readThreadShell(scopeThreadRef(ref.environmentId, surface.threadId)) === null
      )
    ) {
      // The server keeps a side chat with a run or message. Reopen skips one it deleted.
      void deleteThread({
        environmentId: ref.environmentId,
        input: { threadId: surface.threadId, onlyIfUnused: true },
      });
    }`,
          `    // Closing a tab only hides it. Empty side chats can contain an unsent composer draft.`,
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/useSideChat.ts')) return {
        code: anchorPatch('useSideChat.ts', code, [[
          'import { useRef } from "react";',
          'import { useRef, useState } from "react";',
        ], [
          '  const pendingRef = useRef(false);',
          '  const pendingRef = useRef(false);\n  const [pending, setPending] = useState(false);',
        ], [
          '    pendingRef.current = true;\n    return start(threadRef, message).finally(() => {\n      pendingRef.current = false;\n    });',
          '    pendingRef.current = true;\n    setPending(true);\n    return start(threadRef, message).finally(() => {\n      pendingRef.current = false;\n      setPending(false);\n    });',
        ], [
          '  return { available: input.threadRef !== null, open: useStableCallback(open) };',
          '  return { available: input.threadRef !== null, pending, open: useStableCallback(open) };',
        ]]),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/chat/TimelineUserMessageRow.tsx')) return { code: timelineMessageEdit(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/TimelineAssistantRows.tsx')) return { code: timelineResponseFork(code), map: null };
      if (id === resolve(T3_WEB, 'components/chat/useThreadLifecycle.tsx')) return {
        code: anchorPatch('useThreadLifecycle.tsx', code, [[
          '          canForceStop: forceStop.canForceStop,',
          `          canForceStop: forceStop.canForceStop && (environmentId !== HOH_ENVIRONMENT_ID ||
            (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost["home"] }).__HOH_HOME__?.canForceStopFromRun(activeThread.id, runStop.runId) === true),`,
        ]], `import { HOH_ENVIRONMENT_ID } from ${JSON.stringify(resolve(HOST, 'config.ts'))};\n`
          + `import type { HohHost } from ${JSON.stringify(resolve(HOST, 'host.ts'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/Sidebar.tsx')) return { code: sidebarExportOverlay(sidebarList(code)), map: null };
      if (id === resolve(T3_WEB, 'components/sidebar/SidebarFolderDrop.tsx')) return {
        code: anchorPatch('SidebarFolderDrop.tsx', code, [
          ['  const bridge = window.desktopBridge;', '  const bridge = window.desktopBridge;\n  const nativeDrop = useNativeProjectFolderDrop(openLocalWorkspace);'],
          ['      className="relative flex min-h-0 flex-1 flex-col"', '      ref={nativeDrop.zone}\n      className="relative flex min-h-0 flex-1 flex-col"'],
          ['        if (folders.length > 0) void addFolders(folders);', '        if (!nativeDrop.enabled && folders.length > 0) void addFolders(folders);'],
          ['        if (files.length > 0 && !claimedByRow) {', '        if (!nativeDrop.enabled && files.length > 0 && !claimedByRow) {'],
          ['          {bridge === undefined', '          {bridge === undefined && !nativeDrop.enabled'],
        ], `import { useNativeProjectFolderDrop } from ${JSON.stringify(resolve(UI, 'src/t3-entry/use-native-project-folder-drop.ts'))};\n`),
        map: null,
      };
      if (id === resolve(T3_WEB, 'components/AppSidebarLayout.tsx')) return { code: sidebarLayout(code), map: null };
      if (id === resolve(T3_WEB, 'components/sidebar/SidebarChrome.tsx')) return { code: sidebarChrome(code), map: null };
      if (id === resolve(T3_WEB, 'components/sidebar/SidebarThreadUndoNotice.tsx')) return {
        code: anchorPatch('SidebarThreadUndoNotice.tsx', code, [
          ['    <SidebarMenuItem\n', '    <SidebarMenuItem data-hoh-hide-in-rail=""\n'],
        ]), map: null,
      };
      if (id === resolve(T3_WEB, 'components/sidebar/SidebarUpdatePill.tsx')) return {
        code: anchorPatch('SidebarUpdatePill.tsx', code, [
          ['<SidebarMenuItem className="ml-auto flex flex-1">', '<SidebarMenuItem className="ml-auto flex flex-1" data-hoh-hide-in-rail="">'],
        ]), map: null,
      };
      if (id === resolve(T3_WEB, 'shortcuts/chatRouteCommands.ts')) return { code: chatRouteCommands(code), map: null };
      if (id === resolve(T3_WEB, 'components/NoProjectsHero.tsx')) return { code: noProjectsHero(code), map: null };
      if (id === resolve(T3_WEB, 'components/settings/ProviderInstanceCard.tsx')) return { code: providerInstanceCard(code), map: null };
      return null;
    },
    generateBundle() {
      if (!routerStoragePatched) this.error('TanStack scroll-restoration.js was not patched; check the router dependency');
    },
  };
}

/** Страница T3 — вход окна: dist/t3.html → dist/index.html (та же папка, относительные адреса не меняются). */
function t3Page(): Plugin {
  return {
    name: 'hoh-t3-page',
    enforce: 'post',
    generateBundle(_options, bundle) {
      const page = bundle[T3_PAGE];
      if (!page || page.type !== 'asset') return this.error(`нет ${T3_PAGE} в сборке`);
      delete bundle[T3_PAGE];
      this.emitFile({ type: 'asset', fileName: 'index.html', source: page.source });
    },
  };
}

/** Основная сборка (прежняя оболочка): копия её страницы как legacy.html — её не перезапишет сборка T3. */
export function legacyCopy(): Plugin {
  return {
    name: 'hoh-legacy-copy',
    enforce: 'post',
    generateBundle(_options, bundle) {
      const page = bundle['index.html'];
      if (page?.type === 'asset') this.emitFile({ type: 'asset', fileName: 'legacy.html', source: page.source });
    },
  };
}

// Переменные сборки T3 (их vite.config.ts): облако, ретрансляция, телеметрия и обновления выключены пустыми значениями.
const T3_ENV = [
  'VITE_WS_URL', 'VITE_T3CODE_RELAY_URL', 'VITE_CLERK_PUBLISHABLE_KEY', 'VITE_CLERK_JWT_TEMPLATE',
  'VITE_CLERK_CLI_OAUTH_CLIENT_ID', 'VITE_RELAY_OTLP_TRACES_URL', 'VITE_RELAY_OTLP_TRACES_DATASET',
  'VITE_RELAY_OTLP_TRACES_TOKEN', 'VITE_HOSTED_APP_URL', 'VITE_HOSTED_APP_CHANNEL', 'VITE_RELEASE_CHANNEL',
  'VITE_DEV_SERVER_URL', 'T3CODE_DESKTOP_UPDATE_REPOSITORY', 'T3CODE_FEATURE_SECRETS',
];
/** Версия программы в окне T3 (их APP_VERSION) — версия окна HoH. */
const APP_VERSION = JSON.parse(readFileSync(resolve(UI, '../apps/hoh-desktop/tauri.conf.json'), 'utf8')).version as string;

/** Скрытые маршруты сверяются с файлами T3: тот же id в createFileRoute, иначе сборка останавливается. */
export function checkHiddenRoutes(web: string): void {
  for (const [file, to] of Object.entries(HIDDEN_ROUTES)) {
    const path = resolve(web, 'routes', file + '.tsx');
    if (!existsSync(path)) throw new Error(`features.ts: нет маршрута T3 ${file}.tsx`);
    if (!readFileSync(path, 'utf8').includes(`createFileRoute(${JSON.stringify(routeId(file))})`)) {
      throw new Error(`features.ts: id маршрута ${file} в T3 не ${routeId(file)}`);
    }
    if (Object.keys(HIDDEN_ROUTES).some((hidden) => routeId(hidden).replace('/_chat', '') === to)) {
      throw new Error(`features.ts: ${file} уводит на скрытую страницу ${to}`);
    }
  }
}

/** Скрытые компоненты сверяются с файлами T3: файл есть, названный экспорт в нём есть, иначе сборка останавливается.
 * Так же — логика палитры: filterCommandPaletteGroups в ней есть. */
export function checkHiddenComponents(web: string): void {
  if (!/export function filterCommandPaletteGroups\b/.test(readFileSync(resolve(web, PALETTE_LOGIC), 'utf8'))) {
    throw new Error(`features.ts: ${PALETTE_LOGIC} не экспортирует filterCommandPaletteGroups`);
  }
  for (const [file, names] of Object.entries(HIDDEN_COMPONENTS)) {
    const path = resolve(web, file);
    if (!existsSync(path)) throw new Error(`features.ts: нет компонента T3 ${file}`);
    const code = readFileSync(path, 'utf8');
    for (const name of names) {
      const exported = name === 'default'
        ? /export default /.test(code)
        : new RegExp(`export (?:const|function) ${name}\\b`).test(code);
      if (!exported) throw new Error(`features.ts: ${file} не экспортирует ${name}`);
    }
  }
}

export function t3Config(): UserConfig {
  if (!existsSync(resolve(T3_WEB, 'main.tsx'))) {
    throw new Error('нет основы T3 (src/t3/base/web/main.tsx): сначала перенос u2 (scripts/t3-sync.py)');
  }
  checkHiddenRoutes(T3_WEB);
  checkHiddenComponents(T3_WEB);
  return {
    // От корня приложения (tauri://localhost/), а не от страницы: роутер T3 меняет путь (/settings/general),
    // и после перезагрузки на таком пути относительные адреса ресурсов не нашлись бы.
    base: '/',
    root: UI,
    // boot-theme.js — их встроенный сценарий темы до запуска, вынесенный в файл (CSP окна: script-src 'self').
    publicDir: resolve(import.meta.dirname, 'public'),
    // React Compiler, как в их vite.config.ts (`react({ compiler: true })`): код T3 рассчитывает на его мемоизацию
    // (синхронизация состояния во время отрисовки, напр. useWorktreeSetup в ChatView), без него — бесконечная отрисовка.
    plugins: [hohT3(), react({ compiler: true }), tailwindcss(), t3Page()],
    clearScreen: false,
    resolve: { alias: t3Aliases() },
    define: {
      ...Object.fromEntries(T3_ENV.map((name) => [`import.meta.env.${name}`, '""'])),
      // T3 ходит на этот адрес (hoh-host/README.md): сокет и fetch отвечает хост в странице, сети нет.
      'import.meta.env.VITE_HTTP_URL': JSON.stringify(HOH_HTTP_URL),
      'import.meta.env.APP_VERSION': JSON.stringify(APP_VERSION),
    },
    assetsInclude: ['**/*.wasm'],
    worker: { format: 'es' },
    build: {
      target: 'es2022',
      sourcemap: false,
      assetsInlineLimit: 0,
      outDir: resolve(UI, 'dist'),
      emptyOutDir: false,
      assetsDir: T3_ASSETS,
      rolldownOptions: { input: { t3: resolve(UI, T3_PAGE) } },
    },
  };
}
