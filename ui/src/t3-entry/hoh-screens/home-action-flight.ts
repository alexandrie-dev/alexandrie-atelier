/** Prevents concurrent Home actions before React has a chance to rerender. */
export function createActionFlight() {
  let active = false;
  return {
    get active() { return active; },
    async run<T>(operation: () => Promise<T>): Promise<{ started: boolean; value?: T }> {
      if (active) return { started: false };
      active = true;
      try {
        return { started: true, value: await operation() };
      } finally {
        active = false;
      }
    },
  };
}

export function actionErrorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message.trim() ? error.message : fallback;
}
