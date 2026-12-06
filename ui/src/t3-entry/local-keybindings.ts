import {
  KeybindingRule,
  MAX_KEYBINDINGS_COUNT,
  ServerRemoveKeybindingInput,
  ServerUpsertKeybindingInput,
  type ServerConfigIssue,
} from '@t3tools/contracts';
import {
  DEFAULT_KEYBINDINGS,
  compileResolvedKeybindingRule,
  compileResolvedKeybindingsConfig,
  mergeWithDefaultKeybindings,
} from '@t3tools/shared/keybindings';
import { fromLenientJson } from '@t3tools/shared/schemaJson';
import * as Schema from 'effect/Schema';
import type { KeybindingsDisk, KeybindingsFileSnapshot } from '../hoh-host/engine.ts';
import type { HohStorage } from '../hoh-host/host.ts';

const LEGACY_KEY = 'hoh.keybindings.v1';
const MIGRATED_KEY = 'hoh.keybindings.migrated.v1';
const decodeRule = Schema.decodeUnknownOption(KeybindingRule);
const decodeArray = Schema.decodeUnknownOption(fromLenientJson(Schema.Array(Schema.Unknown)));

type Entry = { value: unknown; rule: KeybindingRule | null };

function toEntry(value: unknown): Entry {
  const parsed = decodeRule(value);
  return { value, rule: parsed._tag === 'Some' && compileResolvedKeybindingRule(parsed.value) ? parsed.value : null };
}

function ruleIdentity(rule: KeybindingRule) {
  const resolved = compileResolvedKeybindingRule(rule);
  if (!resolved) throw new Error('Enter a valid shortcut and condition.');
  return JSON.stringify(resolved);
}

function shortcutContext(rule: KeybindingRule) {
  const resolved = compileResolvedKeybindingRule(rule);
  return JSON.stringify([resolved?.shortcut, resolved?.whenAst ?? null]);
}

function decodeFile({ contents, readError }: KeybindingsFileSnapshot) {
  if (readError) return undefined;
  if (contents === null) return [];
  const decoded = decodeArray(contents);
  if (decoded._tag === 'None') return undefined;
  return decoded.value.map(toEntry);
}

function backfillDefaults(entries: readonly Entry[]): Entry[] {
  const valid = entries.flatMap(entry => entry.rule ? [entry.rule] : []);
  const commands = new Set(valid.map(rule => rule.command));
  const shortcuts = new Set(valid.map(shortcutContext));
  const missing = DEFAULT_KEYBINDINGS.filter(rule => !commands.has(rule.command) && !shortcuts.has(shortcutContext(rule)));
  return [...missing.slice(0, Math.max(0, MAX_KEYBINDINGS_COUNT - entries.length)).map(toEntry), ...entries];
}

function legacyRules(storage: HohStorage | null) {
  try {
    const data = JSON.parse(storage?.getItem(LEGACY_KEY) ?? 'null');
    if (Array.isArray(data)) return data.slice(-MAX_KEYBINDINGS_COUNT).map(toEntry);
  } catch { /* An unreadable older setting has no active overrides. */ }
  return [];
}

function configState(entries: readonly Entry[] | undefined, readError?: string) {
  const issues: ServerConfigIssue[] = entries === undefined
    ? [{ kind: 'keybindings.malformed-config', message: readError ?? 'keybindings.json must contain a JSON array.' }]
    : entries.flatMap((entry, index) => entry.rule ? [] : [{
      kind: 'keybindings.invalid-entry' as const, index,
      message: `Keybinding rule ${index + 1} has an invalid shortcut, command, or condition.`,
    }]);
  const keybindings = mergeWithDefaultKeybindings(compileResolvedKeybindingsConfig(
    entries?.flatMap(({ rule }) => rule ? [rule] : []) ?? [],
  ));
  return { keybindings, issues };
}

function json(entries: readonly Entry[]) {
  return JSON.stringify(entries.map(entry => entry.value), null, 2) + '\n';
}

function upsert(entries: readonly Entry[], input: unknown): Entry[] {
  const { replace, ...rule } = Schema.decodeUnknownSync(ServerUpsertKeybindingInput)(input);
  const nextId = ruleIdentity(rule);
  const replaceId = replace ? ruleIdentity(replace) : null;
  const siblings = rule.when === 'false' && replace
    && !entries.some(entry => entry.rule?.command === rule.command)
    ? DEFAULT_KEYBINDINGS.filter(entry => entry.command === rule.command && ruleIdentity(entry) !== replaceId).map(toEntry)
    : [];
  const retained = entries.filter(({ rule: entry }) => {
    if (!entry) return true;
    const id = ruleIdentity(entry);
    return id !== nextId && id !== replaceId;
  });
  const slots = MAX_KEYBINDINGS_COUNT - siblings.length - 1;
  return [...siblings, ...retained.slice(-slots), { value: rule, rule }];
}

function remove(entries: readonly Entry[], input: unknown): Entry[] {
  const id = ruleIdentity(Schema.decodeUnknownSync(ServerRemoveKeybindingInput)(input));
  return entries.filter(({ rule }) => rule === null || ruleIdentity(rule) !== id);
}

export function keybindingStore(storage: HohStorage | null, disk?: KeybindingsDisk) {
  let migrated = false;
  try { migrated = storage?.getItem(MIGRATED_KEY) === 'true'; } catch { /* Files remain authoritative. */ }
  let entries = migrated && disk ? [] : legacyRules(storage);
  let current = configState(entries);
  let file: KeybindingsFileSnapshot | null = null;
  let synchronized = false;
  let unreadable = false;
  let pending = Promise.resolve();

  const serial = <Value,>(run: () => Promise<Value>): Promise<Value> => {
    const next = pending.then(run);
    pending = next.then(() => undefined, () => undefined);
    return next;
  };

  const adopt = (snapshot: KeybindingsFileSnapshot) => {
    if (!unreadable && file?.path === snapshot.path && file.revision === snapshot.revision) return;
    unreadable = false;
    file = snapshot;
    current = configState(decodeFile(snapshot), snapshot.readError);
  };

  const prepare = async (required = false) => {
    if (!disk) throw new Error('The local keybindings file is unavailable.');
    let snapshot = await disk.read();
    const decoded = decodeFile(snapshot);
    if (snapshot.revision === null && (!synchronized || required)) {
      snapshot = await disk.write(snapshot.revision, json(backfillDefaults(migrated ? [] : entries))) ?? await disk.read();
    } else if (!synchronized && decoded?.every(entry => entry.rule !== null)) {
      const completed = backfillDefaults(decoded);
      if (completed.length !== decoded.length) {
        snapshot = await disk.write(snapshot.revision, json(completed)) ?? await disk.read();
      }
    }
    if (snapshot.revision !== null) {
      synchronized = true;
      if (!migrated) {
        migrated = true;
        try { storage?.setItem(MIGRATED_KEY, 'true'); } catch { /* The configuration file is already saved. */ }
      }
    }
    return snapshot;
  };

  const commit = (transform: (rules: readonly Entry[]) => Entry[]) => serial(async () => {
    if (!disk) {
      if (!storage) throw new Error('Local preferences storage is unavailable.');
      const next = transform(entries);
      storage.setItem(LEGACY_KEY, json(next));
      entries = next;
      current = configState(entries);
      return current;
    }
    for (let attempt = 0; attempt < 2; attempt++) {
      const snapshot = await prepare(true);
      const source = decodeFile(snapshot);
      if (!source) throw new Error('Fix keybindings.json before editing a rule.');
      const saved = await disk.write(snapshot.revision, json(transform(source)));
      if (saved) {
        adopt(saved);
        return current;
      }
    }
    throw new Error('keybindings.json changed while saving. Try the edit again.');
  });

  return {
    keybindingState: () => ({ ...current, path: file?.path ?? null }),
    watchKeybindings(onChange: (pathChanged: boolean) => void) {
      if (!disk) return () => {};
      let active = true;
      let timer: ReturnType<typeof setTimeout>;
      const poll = async () => {
        await serial(async () => {
          try {
            const snapshot = await prepare();
            if (!active) return;
            const previousPath = file?.path;
            const previous = current;
            adopt(snapshot);
            if (previousPath !== file?.path || previous !== current) onChange(previousPath !== file?.path);
          } catch {
            if (active && !unreadable) {
              unreadable = true;
              current = { ...current, issues: [{
                kind: 'keybindings.malformed-config',
                message: 'Could not read the local keybindings file.',
              }] };
              onChange(false);
            }
          }
        });
        if (active) timer = setTimeout(poll, 750);
      };
      void poll();
      return () => { active = false; clearTimeout(timer); };
    },
    prepareKeybindingsFile: () => serial(async () => {
      const snapshot = await prepare(true);
      if (snapshot.revision === null) throw new Error('The keybindings file could not be opened.');
    }),
    upsertKeybinding: (input: unknown) => commit(rules => upsert(rules, input)),
    removeKeybinding: (input: unknown) => commit(rules => remove(rules, input)),
  };
}
