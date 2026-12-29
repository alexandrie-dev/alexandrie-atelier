import type { LaunchEditorInput, ProjectListEntriesInput, ProjectReadFileInput, ProjectSearchContentsInput, ProjectWriteFileInput } from '@t3tools/contracts';
import type { EnvironmentPlatform } from './config.ts';
import type { HohEngine } from './engine.ts';
import { englishError } from './errors.ts';
import { RpcFailure } from './wire.ts';

function contains(root: string, path: string) {
  return path === root || path.startsWith(root.endsWith('/') ? root : `${root}/`);
}

function projectRootForPath(known: readonly string[], path: string, preferred?: string) {
  if (preferred && known.includes(preferred) && contains(preferred, path)) return preferred;
  return known.filter(candidate => contains(candidate, path)).sort((left, right) => right.length - left.length)[0];
}

export function supportsWorkspacePlanSave(engine: HohEngine, platform?: EnvironmentPlatform): boolean {
  return typeof engine.saveProjectPlan === 'function' && (platform?.os === 'linux' || platform?.os === 'darwin');
}

export function supportsWorkspaceTextEditing(engine: HohEngine, platform?: EnvironmentPlatform): boolean {
  return typeof engine.writeProjectFile === 'function' && (platform?.os === 'linux' || platform?.os === 'darwin');
}

type FileIdentity = NonNullable<Parameters<NonNullable<HohEngine['writeProjectFile']>>[0]['identity']>;

export function projectFileHandlers(
  engine: HohEngine,
  start: () => Promise<void>,
  roots: () => readonly string[],
  platform?: EnvironmentPlatform,
  openKeybindings?: (input: LaunchEditorInput) => Promise<boolean>,
  writeIdentity?: (cwd: string) => FileIdentity | undefined,
) {
  const savePlan = supportsWorkspacePlanSave(engine, platform) ? engine.saveProjectPlan?.bind(engine) : undefined;
  const writeText = supportsWorkspaceTextEditing(engine, platform) ? engine.writeProjectFile?.bind(engine) : undefined;
  const checkRoot = (cwd: string) => {
    if (!roots().includes(cwd)) throw new Error('Open the folder as a HoH project first.');
  };
  return {
    'projects.searchContents': async (input: ProjectSearchContentsInput) => {
      try {
        await start();
        checkRoot(input.cwd);
        if (!engine.searchProjectContents) throw new Error('Project content search is unavailable in this window.');
        return await engine.searchProjectContents(input);
      } catch (error) {
        throw new RpcFailure({
          _tag: 'ProjectSearchContentsError', cwd: input.cwd, queryLength: input.query.length,
          limit: input.limit, message: englishError(error),
        });
      }
    },
    'projects.listEntries': async ({ cwd, directoryPath = '' }: ProjectListEntriesInput) => {
      try {
        await start();
        checkRoot(cwd);
        if (!engine.listProjectEntries) throw new Error('Project files are unavailable in this window.');
        return await engine.listProjectEntries({ cwd, directoryPath });
      } catch (error) {
        throw new RpcFailure({ _tag: 'ProjectListEntriesError', cwd, message: englishError(error) });
      }
    },
    'projects.readFile': async ({ cwd, relativePath, allowMissing = false }: ProjectReadFileInput) => {
      try {
        await start();
        let projectRoot: string | undefined = cwd;
        if (relativePath.startsWith('/')) {
          // Match the native path components, then pass the original spelling for native validation.
          const lookupPath = '/' + relativePath.split('/').filter(part => part && part !== '.').join('/');
          projectRoot = projectRootForPath(roots(), lookupPath, cwd);
          if (projectRoot === undefined) {
            // Only a preview may read a single external file. Keep the chat's cwd
            // as the authorized context and never register the target's parent.
            checkRoot(cwd);
            if (allowMissing) throw new RpcFailure({
              _tag: 'ProjectReadFileError', cwd, relativePath,
              failure: 'workspace_path_outside_root', operationPath: relativePath,
              message: 'Optional file reads must stay inside a project.',
            });
          }
        } else {
          checkRoot(cwd);
        }
        if (!engine.readProjectFile) throw new Error('Project files are unavailable in this window.');
        return await engine.readProjectFile({
          cwd: projectRoot ?? cwd, path: relativePath, allowMissing,
          ...(projectRoot === undefined ? { externalPreview: true } : {}),
        });
      } catch (error) {
        if (error instanceof RpcFailure) throw error;
        // Directory and binary replies select the corresponding T3 preview surface.
        const native = error as { failure?: unknown } | null;
        const failure = ['workspace_path_outside_root', 'resolved_path_outside_root', 'path_not_file', 'binary_file']
          .find(value => value === native?.failure) ?? 'operation_failed';
        throw new RpcFailure({
          _tag: 'ProjectReadFileError', cwd, relativePath, failure, message: englishError(error),
          ...(relativePath.startsWith('/') ? { operationPath: relativePath } : {}),
        });
      }
    },
    ...(savePlan || writeText ? {
      'projects.writeFile': async ({ cwd, relativePath, contents, expectedFileRevision }: ProjectWriteFileInput) => {
        try {
          await start();
          checkRoot(cwd);
          if (expectedFileRevision !== undefined) {
            if (!writeText || !writeIdentity) throw new Error('Editing files is unavailable in this window.');
            const identity = writeIdentity(cwd);
            return await writeText({ cwd, path: relativePath, contents, expectedFileRevision,
              ...(identity ? { identity } : {}) });
          }
          if (!savePlan) throw new Error('Reload the file before editing it.');
          return await savePlan({ cwd, path: relativePath, contents });
        } catch (error) {
          const native = error as { failure?: unknown; recoveryPath?: unknown } | null;
          const failure = ['file_changed', 'workspace_path_outside_root', 'resolved_path_outside_root', 'binary_file']
            .find(value => value === native?.failure) ?? 'operation_failed';
          const recoveryPath = native?.recoveryPath;
          throw new RpcFailure({
            _tag: 'ProjectWriteFileError', cwd, relativePath, failure, message: englishError(error),
            ...(failure === 'file_changed' && typeof recoveryPath === 'string' && recoveryPath ? { recoveryPath } : {}),
          });
        }
      },
    } : {}),
    'shell.openInEditor': async (input: LaunchEditorInput) => {
      const path = input.cwd;
      try {
        await start();
        if (await openKeybindings?.(input)) return;
        const root = projectRootForPath(roots(), path, input.projectRoot);
        if (!root) throw new Error('Open the folder as a HoH project first.');
        if (!engine.openProjectEditor) throw new Error('Editor actions are unavailable in this window.');
        await engine.openProjectEditor({ cwd: root, path, editor: input.editor, ...(input.position ? { position: input.position } : {}) });
      } catch (error) {
        throw new RpcFailure({
          _tag: 'ExternalLauncherEditorSpawnError',
          editor: input.editor, target: path, command: input.editor, args: [], cause: englishError(error),
        });
      }
    },
  };
}
