# T3 chat tests

The adjacent suites are adapted from `apps/web/src/components/chat` in T3 Code, commit `803f21f6` (MIT). Their relative imports point to Atelier’s vendored `ui/src/t3/base/web` implementation.

The standalone `history.browser.mjs` exercises history navigation, tool-heavy history loading, draft restoration, sending, Markdown copy, image paste/preview/removal, and approval dispatch through Playwright and the fake host bridge. Run it with `node ui/tests/t3-port/chat/history.browser.mjs` after building `ui/dist`, or set `HOH_T3_DIST` to a matching build.

Additional T3 chat component suites run in Chromium through the separate browser configuration. See the [upstream inventory](../inventory.tsv) for browser tests that still need adaptation.
