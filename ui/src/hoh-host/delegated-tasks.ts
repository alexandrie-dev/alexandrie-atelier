/** T3 uses one command ID for the task, child thread, and original child message. */
export function delegatedThreadId(commandId: string): string {
  return 'hoh-task-' + commandId;
}

export function delegatedMessageId(commandId: string): string {
  return 'task-' + commandId;
}

export const DELEGATED_COMPLETION_SOURCE = 'delegated-completion';

export function delegatedCompletionMessageId(childId: string): string {
  return 'delegated-result-' + childId;
}

/** Atelier's run root identifies its durable starting prompt, not any native Agent tool call. */
export function delegatedParentNodeId(runId: string): string {
  return 'root-' + runId;
}
