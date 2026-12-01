# T3 chat tests

The adjacent suites are adapted from `apps/web/src/components/chat` in T3 Code, commit `803f21f6` (MIT). Their relative imports point to Atelier’s vendored `ui/src/t3/base/web` implementation.

The standalone `history.browser.mjs` exercises history navigation, tool-heavy history loading, draft restoration, sending, and image paste/preview through Playwright and the fake host bridge. Run it with `node ui/tests/t3-port/chat/history.browser.mjs` after building `ui/dist`, or set `HOH_T3_DIST` to a matching build.

Additional T3 chat component suites run in Chromium through the separate browser configuration. The following upstream chat browser suites still need validation or adaptation.

- `BackgroundWorkDetails.browser.test.tsx`
- `ChatHeader.browser.test.tsx`
- `ChatMarkdownMedia.browser.test.tsx`
- `ChildThreadApprovals.browser.test.tsx`
- `CollapsedComposerPromptPreview.browser.test.tsx`
- `ComposerBannerStack.browser.test.tsx`
- `ComposerModelEffort.browser.test.tsx`
- `ComposerPendingUserInputPanel.direction.browser.test.tsx`
- `ComposerPendingUserInputPanel.navigation.browser.test.tsx`
- `ComposerPermissionsSection.browser.test.tsx`
- `ComposerPrimaryActions.browser.test.tsx`
- `ComposerStashMenu.browser.test.tsx`
- `DraftHeroHeadline.browser.test.tsx`
- `ExpandedImageDialog.browser.test.tsx`
- `HtmlRenderDialog.browser.test.tsx`
- `HtmlRenderFrame.browser.test.tsx`
- `MarkdownCodeBlock.browser.test.tsx`
- `MarkdownExternalLink.browser.test.tsx`
- `MarkdownMath.browser.test.tsx`
- `MarkdownThreadLink.browser.test.tsx`
- `McpAppFrame.browser.test.tsx`
- `MessagesTimeline.browser.test.tsx`
- `OpenInPicker.browser.test.tsx`
- `ProviderModelPicker.browser.test.tsx`
- `ProviderModelPicker.composition.browser.test.tsx`
- `QueuedRunsControl.browser.test.tsx`
- `ThreadAutomationsPanel.permissions.browser.test.tsx`
- `ThreadDetailsCard.browser.test.tsx`
- `ThreadDetailsPanel.browser.test.tsx`
- `ThreadDetailsPrRow.browser.test.tsx`
- `ThreadRelationshipsControl.browser.test.tsx`
- `ThreadRelationshipsControl.remote-parent.browser.test.tsx`
- `ThreadServersPanel.browser.test.tsx`
- `preparingComposerImages.browser.test.tsx`
- `threadContextDrag.browser.test.tsx`
- `threadFindHighlights.browser.test.tsx`
- `timelineMinimapWheel.browser.test.ts`
- `timelineViewport.browser.test.tsx`
- `useChatShortcuts.browser.test.tsx`
- `useComposerAttachmentIntake.browser.test.tsx`
- `useComposerContextImport.browser.test.tsx`
- `useComposerMultilinePrompt.browser.test.tsx`
- `useComposerResume.browser.test.tsx`
- `useComposerSelection.browser.test.tsx`
- `useComposerStash.browser.test.tsx`
- `useDraftEnvironmentRouting.browser.test.tsx`
- `useFocusComposerOnThreadOpen.browser.test.tsx`
- `useQueuedRunEdit.browser.test.tsx`
- `useThreadLifecycle.browser.test.tsx`
