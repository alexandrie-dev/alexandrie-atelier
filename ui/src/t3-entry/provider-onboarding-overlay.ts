function replaceOnce(code: string, before: string, after: string, anchor: string): string {
  const first = code.indexOf(before);
  if (first < 0 || code.indexOf(before, first + before.length) >= 0) {
    throw new Error(`WelcomePage.tsx: expected one ${anchor} anchor`);
  }
  return code.slice(0, first) + after + code.slice(first + before.length);
}

/** Route the first-run install action through Atelier's provider setup UI. */
export function welcomeProviderActions(code: string, setupComponentPath: string): string {
  const from = code.indexOf('    // Settings updates a broken CLI');
  const to = code.indexOf('\n  };', from);
  if (from < 0 || to < 0) throw new Error('WelcomePage.tsx: missing provider setup actions');
  let next = code.slice(0, from) + `    if (provider.driver === "pi" && provider.installed) return settingsAction(gt("Configure Pi"));
    const installSetup = !provider.installed && (state === "install" || state === "attention")
      && (isInstallableDriver(provider.driver) || provider.driver === "pi" || provider.driver === "kimi");
    const retryClaude = state === "attention" && provider.installed
      && provider.driver === "claudeAgent" && provider.auth.status === "unknown";
    const retryKimi = state === "signIn" && provider.installed && provider.driver === "kimi";
    if (installSetup || retryClaude || retryKimi) {
      return <HohProviderWelcomeSetup provider={provider} environmentId={environmentId} />;
    }
    return settingsAction(state === "signIn" || provider.auth.status === "unauthenticated" ? gt("Sign in") : gt("Details"));` + code.slice(to);
  next = replaceOnce(next,
    '  const detail =\n    state === "install"',
    '  const detail = !provider.installed && state === "attention" && !provider.unavailableReason ? gt("Not installed") :\n    state === "install"',
    'missing agent detail');
  // Atelier launches terminals in saved chats; the provider wizard has its own setup flow.
  const setupTerminalScope = 'useEnvironmentScope(environmentId, AuthTerminalOperateScope)';
  if (next.split(setupTerminalScope).length !== 4) {
    throw new Error('WelcomePage.tsx: expected three setup terminal controls');
  }
  next = next.replaceAll(
    setupTerminalScope,
    'useEnvironmentScope(environmentId === "hoh-local" ? null : environmentId, AuthTerminalOperateScope)',
  );
  next = replaceOnce(next,
    '      <Collapsible open={showMore} onOpenChange={setMoreOpen}>',
    '      {available.length > 0 || acpAllowed ? <Collapsible open={showMore} onOpenChange={setMoreOpen}>',
    'provider list start');
  next = replaceOnce(next,
    '      </Collapsible>\n      {codexSetupProvider',
    '      </Collapsible> : null}\n      {codexSetupProvider',
    'provider list end');
  const importLine = `import { ProviderWelcomeSetup as HohProviderWelcomeSetup } from ${JSON.stringify(setupComponentPath)};\n`;
  if (next.includes(importLine)) return next;
  const insertion = next.indexOf('\n') + 1;
  return next.slice(0, insertion) + importLine + next.slice(insertion);
}

/** Found folders are suggestions only: Start must never inherit an implicit import selection. */
export function welcomeProjectSuggestions(code: string): string {
  const selected = `  const selected = importSelection?.optedOut
    ? []
    : candidates.filter((candidate) =>
        knownKeys.has(candidate.key)
          ? pickedKeys.has(candidate.key)
          : recentKeys.has(candidate.key),
      );`;
  const optedIn = `  const selected = importSelection?.optedOut
    ? []
    : candidates.filter((candidate) => knownKeys.has(candidate.key) && pickedKeys.has(candidate.key));`;
  if (!code.includes(selected)) throw new Error('WelcomePage.tsx: missing default project selection');
  let next = code.replace(selected, optedIn)
    .replaceAll('Import {count} project and their chats', 'Add {count} project')
    .replaceAll('Import {count} projects and their chats', 'Add {count} projects')
    .replaceAll('Import projects and their chats', 'Choose projects to add');
  const actionsStart = next.indexOf('            <div className="mt-6 flex flex-wrap items-center justify-between gap-3">');
  const actionsEnd = next.indexOf('            <TelemetryNotice', actionsStart);
  if (actionsStart < 0 || actionsEnd < 0) throw new Error('WelcomePage.tsx: missing startup actions');
  next = next.slice(0, actionsStart) + `            <div className="mt-6 flex justify-end">
              <Button disabled={isImporting} onClick={start}>
                {isImporting
                  ? gt("Adding projects…")
                  : newCount > 0
                    ? gt("{count, plural, one {Add {count} project and start} other {Add {count} projects and start}}", { count: newCount })
                    : agentReady ? gt("Start", { $context: "verb, finishes setup" }) : gt("Start without an agent")}
              </Button>
            </div>
` + next.slice(actionsEnd);
  next = replaceOnce(next, '  const start = () => {\n', '  const start = () => {\n    if (holdPageRef.current) return;\n', 'start handler');
  next = replaceOnce(next,
    'const importThreads = useAtomCommand(agentSessionImport, { reportFailure: false });',
    '',
    'conversation import command');
  next = replaceOnce(next,
    'import { agentSessionImport } from "../../state/agentSessions";\n',
    '',
    'conversation import import');
  const importStart = next.indexOf('        const threadImportResult = await importThreads({');
  const importEnd = next.indexOf('\n      }\n      return true;', importStart);
  if (importStart < 0 || importEnd < 0) throw new Error('WelcomePage.tsx: missing history import block');
  next = next.slice(0, importStart) + `        // The user selected this folder; only add the project. Its CLI conversations stay untouched.
        importedProjectsCount += 1;
        importedProjects.set(candidate.key, scopeProjectRef(environmentId, projectId));` + next.slice(importEnd);
  next = replaceOnce(next,
    '  const visibleImportError = canWrite && canImport ? "" : IMPORT_PERMISSION_MESSAGE;',
    `  const [projectError, setProjectError] = useState("");
  const visibleImportError = canWrite && canImport ? projectError : IMPORT_PERMISSION_MESSAGE;`,
    'project error');
  next = replaceOnce(next,
    '    setIsImporting(true);\n    importWarningRef.current = "";',
    '    setIsImporting(true);\n    setProjectError("");\n    importWarningRef.current = "";',
    'clear project error');
  const failureStart = next.indexOf('    const importedThreadCount = importedThreadTotal();\n    if (importedProjectsCount < selection.length)');
  const failureEnd = next.indexOf('    finishAfterImport();', failureStart);
  if (failureStart < 0 || failureEnd < 0) throw new Error('WelcomePage.tsx: missing project add result');
  next = next.slice(0, failureStart) + `    if (importedProjectsCount < selection.length) {
      setProjectError(msg("Could not add all selected projects. Check folder access and try again."));
      return;
    }
` + next.slice(failureEnd);
  next = replaceOnce(next, '    let skippedThreadCount = 0;\n', '', 'unused thread counter');
  next = replaceOnce(next, '    const importedThreads = importedThreadsRef.current;\n', '', 'unused thread history');
  return next;
}

/** HoH has no provider.install backend, so suppress T3's managed Codex installer surface. */
export function disableManagedCodexInstaller(code: string): string {
  const gate = 'mode === "editor" && codexSetupMode === "managed" ? (';
  const count = code.split(gate).length - 1;
  if (count !== 2) throw new Error(`ProviderSettingsPanel.tsx: expected two managed Codex gates, got ${count}`);
  return code.replaceAll(gate, 'false /* HoH does not support provider.install */ ? (');
}
