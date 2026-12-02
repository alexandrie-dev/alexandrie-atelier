/** Scroll to and expand the work-log item that owns a provider-native subagent. */
export function revealSubagentWorkItem(sourceItemId: string): HTMLElement | null {
  const target = Array.from(document.querySelectorAll<HTMLElement>("[data-v2-item-id]"))
    .find((element) => element.dataset.v2ItemId === sourceItemId);
  if (!target) return null;
  target.scrollIntoView({ block: "center", behavior: "smooth" });
  target.focus({ preventScroll: true });
  if (target.getAttribute("aria-expanded") !== "true") target.click();
  return target;
}
