const failedPersistenceBlock = `    await persist(getClientSettingsSnapshot());
  }).catch((error) => {
    console.error(\`\${CLIENT_SETTINGS_PERSISTENCE_ERROR_SCOPE} persist failed\`, {
      operation: "persist",
      ...safeErrorLogAttributes(error),
    });
  });`;

const visibleFailureBlock = `    await persist(getClientSettingsSnapshot());
    toastManager.close("atelier-client-settings-save-failed");
  }).catch((error) => {
    console.error(\`\${CLIENT_SETTINGS_PERSISTENCE_ERROR_SCOPE} persist failed\`, {
      operation: "persist",
      ...safeErrorLogAttributes(error),
    });
    toastManager.add({
      id: "atelier-client-settings-save-failed",
      type: "error",
      title: m(msg("Setting not saved")),
      description: m(msg("This device setting is still shown but was not saved. Try again.")),
      timeout: 0,
      data: {
        secondaryActionProps: {
          children: m(msg("Retry")),
          onClick: () => void persistClientSettingsPatch({}, persist),
        },
      },
    });
  });`;

/** Adds an actionable, translated failure state to T3's local device-setting persistence. */
export function localSettingsSaveFailureOverlay(source: string): string {
  if (!source.includes(failedPersistenceBlock)) {
    throw new Error('useSettings.ts: missing local settings persistence failure handler');
  }
  return source.replace(failedPersistenceBlock, visibleFailureBlock);
}
