import { EnvironmentId, ThreadId } from "@t3tools/contracts";
import { useEffect } from "react";
import { expect, it, vi } from "vite-plus/test";

import { act, render } from "../../render";
import { DraftId, useComposerDraftStore } from "~/composerDraftStore";
import { removeLocalStorageItem } from "~/hooks/useLocalStorage";
import { isMacPlatform } from "~/lib/utils";
import {
  PROMPT_STASH_STORAGE_KEY,
  type PromptStashEntry,
  usePromptStashStore,
  writePromptStashStorageForTest,
} from "~/promptStashStore";
import {
  addPreparingComposerImages,
  countPreparingComposerImages,
  removePreparingComposerImages,
} from "~/components/chat/preparingComposerImages";
import { useComposerStash } from "~/components/chat/useComposerStash";
import { type verifyStashedAttachmentUpload } from "~/lib/attachmentUploadQueue";
import { toastManager } from "~/components/ui/toast";

const verifyUpload = vi.hoisted(() => vi.fn<typeof verifyStashedAttachmentUpload>());
vi.mock("~/lib/attachmentUploadQueue", async (original) => ({
  ...(await original<typeof import("~/lib/attachmentUploadQueue")>()),
  verifyStashedAttachmentUpload: verifyUpload,
}));

type StashInput = Parameters<typeof useComposerStash>[0];

type Stash = ReturnType<typeof useComposerStash>;

function Harness({ input, ready }: { input: StashInput; ready?: (value: Stash) => void }) {
  const stash = useComposerStash(input);
  useEffect(() => ready?.(stash));
  return null;
}

function stashInput(target: DraftId, environmentId: EnvironmentId, promptRef: { current: string }) {
  return {
    environmentId,
    composerDraftTarget: target,
    promptRef,
    readAttachmentDraft: () => ({ images: [], files: [] }),
    readTerminalContexts: () => [],
    routeThreadRef: { environmentId, threadId: ThreadId.make("stash-thread") },
    projectSelectionRequired: false,
    pendingUserInputs: [],
    activePendingProgress: null,
    prompt: promptRef.current,
    composerMenuOpen: false,
    isComposerCollapsedMobile: false,
    composerPreviewAnnotations: [],
    composerReviewComments: [],
    composerThreadContexts: [],
    attachmentTargetKey: target,
    isComposerDraftTargetOpen: () => true,
    composerEditorRef: { current: null },
    isRevertingCheckpoint: () => false,
    pendingThreadImportsRef: { current: new Map() },
    setComposerCursor: vi.fn(),
    setComposerTrigger: vi.fn(),
    importContextRecords: () => new Map(),
    expandMobileComposer: vi.fn(),
  } satisfies StashInput;
}

it("keeps the draft when stashing while a pasted image is still compressing", async () => {
  const target = DraftId.make("stash-preparing-image");
  using _draft = {
    [Symbol.dispose]: () => useComposerDraftStore.getState().clearComposerContent(target),
  };
  using _stash = {
    [Symbol.dispose]: () => {
      writePromptStashStorageForTest("");
      removeLocalStorageItem(PROMPT_STASH_STORAGE_KEY);
    },
  };
  addPreparingComposerImages(target, [
    {
      id: "pasted",
      name: "shot.png",
      file: new File(["png"], "shot.png", { type: "image/png" }),
      hidden: false,
    },
  ]);
  using _preparing = {
    [Symbol.dispose]: () => removePreparingComposerImages(target, new Set(["pasted"])),
  };
  const environmentId = EnvironmentId.make("stash-env");
  const promptRef = { current: "Describe this screenshot" };
  const input = stashInput(target, environmentId, promptRef);
  await using _screen = await render(<Harness input={input} />);

  const mod = isMacPlatform(navigator.platform) ? { metaKey: true } : { ctrlKey: true };
  await act(() => {
    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "s", ...mod, bubbles: true, cancelable: true }),
    );
  });

  expect(usePromptStashStore.getState().entries).toEqual([]);
  expect(promptRef.current).toBe("Describe this screenshot");
  expect(countPreparingComposerImages(target)).toBe(1);
});

it.each([
  "verified", "missing", "failed", "other-environment", "switched-draft", "checkpoint-revert",
] as const)("keeps stash and draft ownership during attachment verification: %s", async (scenario) => {
  const environmentId = EnvironmentId.make("stash-restore-env");
  const target = DraftId.make(`stash-restore-${scenario}`);
  const sibling = DraftId.make(`${target}-sibling`);
  const store = useComposerDraftStore.getState();
  const promptRef = { current: "Current draft  " };
  store.setPrompt(target, promptRef.current);
  store.setPrompt(sibling, "Independent draft");
  using _drafts = {
    [Symbol.dispose]: () => {
      store.clearComposerContent(target);
      store.clearComposerContent(sibling);
    },
  };
  const entry: PromptStashEntry = {
    id: `entry-${scenario}`,
    createdAt: "2026-10-01T00:00:00.000Z",
    prompt: "Stashed details",
    attachments: [],
    droppedImageNames: [],
    files: [{
      id: "notes-id",
      name: "notes.txt",
      mimeType: "text/plain",
      sizeBytes: 5,
      attachmentId: "prepared-notes",
      environmentId: scenario === "other-environment" ? EnvironmentId.make("foreign") : environmentId,
    }],
  };
  const currentEntry = () => usePromptStashStore.getState().entries.find((saved) => saved.id === entry.id);
  expect(usePromptStashStore.getState().stashEntry(entry).durable).toBe(true);
  using _entry = { [Symbol.dispose]: () => { usePromptStashStore.getState().takeEntry(entry.id); } };
  const { promise, resolve } = Promise.withResolvers<Awaited<ReturnType<typeof verifyStashedAttachmentUpload>>>();
  verifyUpload.mockReset();
  verifyUpload.mockReturnValue(promise);
  using toast = vi.spyOn(toastManager, "add");
  let openTarget = target;
  let reverting = false;
  const input = {
    ...stashInput(target, environmentId, promptRef),
    readAttachmentDraft: () => store.getComposerDraft(target) ?? { images: [], files: [] },
    isComposerDraftTargetOpen: (key: string) => key === openTarget,
    isRevertingCheckpoint: () => reverting,
  } satisfies StashInput;
  let stash!: Stash;
  await using _screen = await render(<Harness input={input} ready={(value) => { stash = value; }} />);
  let restoring!: Promise<void>;
  await act(() => { restoring = stash.restoreStashEntryStable(entry); });

  expect(currentEntry()).toEqual(entry);
  expect(store.getComposerDraft(target)?.prompt).toBe("Current draft  ");
  expect(store.getComposerDraft(target)?.files).toEqual([]);
  if (scenario === "other-environment") {
    expect(verifyUpload).not.toHaveBeenCalled();
  } else {
    expect(verifyUpload).toHaveBeenCalledExactlyOnceWith({ environmentId, attachmentId: "prepared-notes" });
  }
  expect(localStorage.getItem(PROMPT_STASH_STORAGE_KEY)).toContain(entry.id);

  await act(async () => {
    if (scenario === "switched-draft") {
      openTarget = sibling;
      promptRef.current = "Independent draft";
    }
    if (scenario === "checkpoint-revert") reverting = true;
    if (scenario === "missing") resolve({ status: "missing" });
    else if (scenario === "failed") resolve({ status: "failed", error: new Error("Temporary lookup failure") });
    else resolve({ status: "verified" });
    await restoring;
  });

  expect(store.getComposerDraft(sibling)?.prompt).toBe("Independent draft");
  expect(store.getComposerDraft(sibling)?.files).toEqual([]);
  if (scenario === "other-environment" || scenario === "switched-draft" || scenario === "checkpoint-revert") {
    expect(currentEntry()).toEqual(entry);
    expect(localStorage.getItem(PROMPT_STASH_STORAGE_KEY)).toContain(entry.id);
    expect(store.getComposerDraft(target)?.prompt).toBe("Current draft  ");
    expect(store.getComposerDraft(target)?.files).toEqual([]);
    if (scenario === "other-environment") {
      expect(toast).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ type: "error" }));
    } else {
      expect(toast).not.toHaveBeenCalled();
    }
    return;
  }
  expect(currentEntry()).toBeUndefined();
  expect(localStorage.getItem(PROMPT_STASH_STORAGE_KEY)).not.toContain(entry.id);
  const draft = store.getComposerDraft(target)!;
  expect(draft.prompt).toContain("Current draft\n\nStashed details");
  expect(draft.prompt).toBe(promptRef.current);
  expect(draft.files).toHaveLength(1);
  expect(draft.files[0]).toMatchObject({ name: "notes.txt", file: null });
  expect(draft.files[0]?.uploadedAttachmentId).toBe(scenario === "missing" ? undefined : "prepared-notes");
  expect(draft.files[0]?.uploadEnvironmentId).toBe(scenario === "missing" ? undefined : environmentId);
  if (scenario === "missing") {
    expect(toast).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      type: "warning", description: expect.stringContaining("this upload expired"),
    }));
  } else {
    expect(toast).not.toHaveBeenCalled();
  }
});
