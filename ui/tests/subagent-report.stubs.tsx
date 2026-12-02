import type { ReactNode } from "react";

export const useGT = () => (message: string, values?: Record<string, unknown>) =>
  message.replace(/\{(\w+)\}/g, (_match, key: string) => String(values?.[key] ?? `{${key}}`));
export const useMessages = () => ({});

export function ThreadHoverCard(props: { children: ReactNode; className?: string }) {
  return <div className={props.className}>{props.children}</div>;
}
export function MiddleTruncate(props: { value: string; className?: string }) {
  return <span className={props.className}>{props.value}</span>;
}
export function ProviderInstanceIcon() { return <span aria-hidden="true">Agent</span>; }
export const deriveProviderInstanceEntries = () => [];
export const shouldShowInstanceBadge = () => false;
export const cn = (...values: Array<string | false | undefined>) => values.filter(Boolean).join(" ");
export const REASONING_EFFORT_OPTION_IDS: string[] = [];
export const getModelSelectionStringOptionValue = () => undefined;
export const resolveSelectableModel = () => undefined;
export const getTraitsSpeedDisplay = () => null;
export function TraitsSpeedIcon() { return null; }
export function resolveSubagentMetadata() {
  return { modelLabel: null, modelSlug: null, workspace: [] as Array<{ label: string; value: string }> };
}
export function subagentDetailPreview(input: { result?: string | null; progress?: string | null }) {
  const detail = input.result ?? input.progress ?? "";
  return detail.length > 280 ? `${detail.slice(0, 280)}…` : detail || null;
}
