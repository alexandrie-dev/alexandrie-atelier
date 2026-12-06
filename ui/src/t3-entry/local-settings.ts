import {
  DEFAULT_SERVER_SETTINGS,
  ProjectId,
  type ProjectScript,
  ProviderInstanceConfigMap,
  ProviderInstanceMutation,
  ServerSettings,
  ServerSettingsPatch,
} from '@t3tools/contracts';
import { applyServerSettingsPatch } from '@t3tools/shared/serverSettings';
import { resolveProjectScripts } from '@t3tools/shared/projectScripts';
import * as Schema from 'effect/Schema';
import { EXECUTOR_INSTANCES } from '../hoh-host/config.ts';
import type { KeybindingsDisk } from '../hoh-host/engine.ts';
import type { HohStorage } from '../hoh-host/host.ts';
import { keybindingStore } from './local-keybindings.ts';

const WINDOW_PREFERENCES_STORAGE_KEY = 'hoh.window-preferences.v1';
const PROVIDER_IDS = new Set<string>(Object.values(EXECUTOR_INSTANCES));

const WindowPreferences = Schema.Struct({
  favorites: ServerSettings.fields.favorites,
  providerModelPreferences: ServerSettings.fields.providerModelPreferences,
  providerInstances: ProviderInstanceConfigMap,
  snoozePresets: ServerSettings.fields.snoozePresets,
  defaultProjectScripts: ServerSettings.fields.defaultProjectScripts,
  projectSettingsOverrides: ServerSettings.fields.projectSettingsOverrides,
  usagePriceOverrides: ServerSettings.fields.usagePriceOverrides,
  usageModelAliases: ServerSettings.fields.usageModelAliases,
  promptSuggestionsEnabled: ServerSettings.fields.promptSuggestionsEnabled,
});
export type HohWindowPreferences = typeof WindowPreferences.Type;
const WindowPreferencesPatch = Schema.Struct({
  favorites: ServerSettingsPatch.fields.favorites,
  providerModelPreferences: ServerSettingsPatch.fields.providerModelPreferences,
  migrateModelPreferences: ServerSettingsPatch.fields.migrateModelPreferences,
  setModelFavorites: ServerSettingsPatch.fields.setModelFavorites,
  setModelsHidden: ServerSettingsPatch.fields.setModelsHidden,
  setProviderModelOrder: ServerSettingsPatch.fields.setProviderModelOrder,
  snoozePresets: ServerSettingsPatch.fields.snoozePresets,
  defaultProjectScripts: ServerSettingsPatch.fields.defaultProjectScripts,
  projectScriptOverrides: ServerSettingsPatch.fields.projectScriptOverrides,
  projectSettingsOverrides: ServerSettingsPatch.fields.projectSettingsOverrides,
  usagePriceOverrides: ServerSettingsPatch.fields.usagePriceOverrides,
  usageModelAliases: ServerSettingsPatch.fields.usageModelAliases,
  promptSuggestionsEnabled: ServerSettingsPatch.fields.promptSuggestionsEnabled,
});

function readJson(storage: HohStorage | null, key: string): unknown {
  try {
    return JSON.parse(storage?.getItem(key) ?? 'null');
  } catch {
    return null;
  }
}

function saveJson(storage: HohStorage | null, key: string, value: unknown) {
  if (!storage) throw new Error('Local preferences storage is unavailable.');
  try {
    storage.setItem(key, JSON.stringify(value));
  } catch {
    throw new Error('Local preferences could not be saved.');
  }
}

function manualAction({ id, name, command, icon }: ProjectScript): ProjectScript {
  return { id, name, command, icon, runOnWorktreeCreate: false };
}

function windowPreferenceStore(storage: HohStorage | null) {
  const stored = Schema.decodeUnknownOption(WindowPreferences)(readJson(storage, WINDOW_PREFERENCES_STORAGE_KEY));
  let preferences: HohWindowPreferences = stored._tag === 'Some' ? stored.value : {
    favorites: null,
    providerModelPreferences: null,
    providerInstances: {},
    snoozePresets: DEFAULT_SERVER_SETTINGS.snoozePresets,
    defaultProjectScripts: DEFAULT_SERVER_SETTINGS.defaultProjectScripts,
    projectSettingsOverrides: DEFAULT_SERVER_SETTINGS.projectSettingsOverrides,
    usagePriceOverrides: DEFAULT_SERVER_SETTINGS.usagePriceOverrides,
    usageModelAliases: DEFAULT_SERVER_SETTINGS.usageModelAliases,
    promptSuggestionsEnabled: DEFAULT_SERVER_SETTINGS.promptSuggestionsEnabled,
  };

  return {
    windowPreferences: () => preferences,
    projectActions: (projectId: string) => resolveProjectScripts(
      { ...DEFAULT_SERVER_SETTINGS, ...preferences },
      { id: ProjectId.make(projectId), scripts: [] },
    ),
    updateWindowPreferences(patch: unknown, rawMutation: unknown) {
      const localPatch = Schema.decodeUnknownSync(WindowPreferencesPatch)(patch);
      if (rawMutation === undefined && Object.keys(localPatch).length === 0) return false;
      const { favorites, providerModelPreferences, snoozePresets, usagePriceOverrides, usageModelAliases, promptSuggestionsEnabled,
        defaultProjectScripts, projectSettingsOverrides } = applyServerSettingsPatch(
        { ...DEFAULT_SERVER_SETTINGS, ...preferences },
        localPatch,
      );
      const providerInstances = { ...preferences.providerInstances };
      if (rawMutation !== undefined) {
        const mutation = Schema.decodeUnknownSync(ProviderInstanceMutation)(rawMutation);
        const { instanceId } = mutation;
        if (!PROVIDER_IDS.has(instanceId) || mutation.operation === 'create') {
          throw new Error('Choose a built-in HoH harness.');
        }
        delete providerInstances[instanceId];
        if (mutation.operation === 'upsert') {
          const { driver, displayName, accentColor } = mutation.instance;
          if (String(driver) !== String(instanceId)) throw new Error('The harness driver cannot change.');
          if (displayName || accentColor) providerInstances[instanceId] = { driver, displayName, accentColor };
        }
      }
      const localProjectOverrides = Object.fromEntries(Object.entries(projectSettingsOverrides).flatMap(([id, entry]) => {
        const { defaultModelSelection, defaultRuntimeMode, defaultThreadEnvMode, newWorktreesStartFromOrigin, defaultProjectScripts } = entry;
        const supported = {
          ...(defaultModelSelection !== undefined ? { defaultModelSelection } : {}),
          ...(defaultRuntimeMode !== undefined ? { defaultRuntimeMode } : {}),
          ...(defaultThreadEnvMode !== undefined ? { defaultThreadEnvMode } : {}),
          ...(newWorktreesStartFromOrigin !== undefined ? { newWorktreesStartFromOrigin } : {}),
          ...(defaultProjectScripts !== undefined ? { defaultProjectScripts: defaultProjectScripts.map(manualAction) } : {}),
        };
        return Object.keys(supported).length ? [[id, supported]] : [];
      }));
      const next = {
        favorites, providerModelPreferences, providerInstances, snoozePresets, usagePriceOverrides, usageModelAliases, promptSuggestionsEnabled,
        defaultProjectScripts: defaultProjectScripts.map(manualAction), projectSettingsOverrides: localProjectOverrides,
      };
      if (JSON.stringify(next) === JSON.stringify(preferences)) return false;
      saveJson(storage, WINDOW_PREFERENCES_STORAGE_KEY, next);
      preferences = next;
      return true;
    },
  };
}

export function createHohLocalSettings(storage: HohStorage | null, disk?: KeybindingsDisk) {
  return { ...keybindingStore(storage, disk), ...windowPreferenceStore(storage) };
}

export type CreateHohLocalSettings = typeof createHohLocalSettings;
