import type { ScopedThreadRef } from "@t3tools/contracts";
import { useLocale } from "gt-react";
import { useComposerDraftStore } from "../../t3/base/web/composerDraftStore";
import { Button } from "../../t3/base/web/components/ui/button";
import { localized } from "./locale";

/** Copy one finished side-chat answer into the parent's unsent composer draft. */
export function SideChatResultTransfer(props: {
  parentRef: ScopedThreadRef;
  threadId: string;
  title: string;
  result: string;
}) {
  const locale = useLocale();
  const marker = `[[side-chat-result:${props.threadId}]]`;
  const current = useComposerDraftStore((store) => store.getComposerDraft(props.parentRef)?.prompt ?? "");
  const copied = current.includes(marker);
  const transfer = () => {
    const draft = useComposerDraftStore.getState();
    const prompt = draft.getComposerDraft(props.parentRef)?.prompt ?? "";
    if (prompt.includes(marker)) return;
    const source = `${marker}\nResult from side chat “${props.title}”:\n${props.result.trim()}`;
    draft.setPrompt(props.parentRef, prompt.trim() ? `${prompt.trim()}\n\n${source}` : source);
  };

  return (
    <Button
      type="button"
      variant="ghost"
      size="xs"
      disabled={!props.result.trim() || copied}
      onClick={transfer}
      aria-label={localized(locale, copied ? "Result already added to parent draft" : "Add result to parent draft", copied ? "Результат уже добавлен в черновик родителя" : "Добавить результат в черновик родителя")}
    >
      {localized(locale, copied ? "Added to draft" : "Add result to draft", copied ? "Добавлено в черновик" : "Добавить в черновик")}
    </Button>
  );
}
