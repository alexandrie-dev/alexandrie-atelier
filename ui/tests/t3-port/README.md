# T3 tests in Atelier

Upstream revision: T3 Code `803f21f6a5211dd83ca26e02f7382a2396338bee`. The [MIT license](LICENSE-T3) applies to the imported tests and fixtures.

The tests import Atelier's sources under `ui/src/t3/base` using the production aliases. Paths and runtime imports were adapted to this checkout. Some assertions use Atelier's terminology or test its equivalent public behavior. Rust integration tests in the existing engine and desktop crates cover the corresponding native boundaries. Tests under `ui/tests/hoh-host` also exercise the compiled window host over its RPC wire.

## Local checks

With Node.js 24 and the UI's locked dependencies installed, run from the repository root:

```sh
npm ci --prefix ui/tests/t3-port --ignore-scripts
npm run --prefix ui test:t3
npm --prefix ui/tests/t3-port run test:browser
npm --prefix ui/tests/t3-port run test:window
```

The browser suites use Chromium and the same React Compiler transform as the production T3 UI. Set `HOH_CHROMIUM` to an installed Chrome or Chromium executable as needed. The window test requires `ui/dist` from the same Atelier checkout. Use `HOH_T3_DIST` to point it at that build. The Vitest dependencies are locked separately from the shipping UI dependencies.

The engine-specific browser checks exercise the actual renderer components. The first uses Firefox and GeckoDriver. Set `HOH_FIREFOX` or `HOH_GECKODRIVER` to select an executable. The second uses GTK 3, system WebKitGTK 4.1, Python GObject bindings, Xvfb, and xdotool on Linux.

```sh
node ui/tests/t3-port/firefox/run-expanded-image-dialog.mjs
xvfb-run -a node ui/tests/t3-port/native/timeline-webkit.mjs
xvfb-run -a -s '-screen 0 1600x1000x24' /usr/bin/python3 ui/tests/t3-port/native/menu-webkit.py
```

The WebKitGTK menu check loads the shipped UI from `ui/dist` (or `HOH_T3_DIST`). It compares the
time to open the chat menu and model picker with one and 115 synthetic chats in fresh profiles.

[Upstream inventory](inventory.tsv) records verified ports and work still needed. The [backend mapping](backend-mapping.md) identifies the Rust integration tests for comparable behaviors and documents the differences in their contracts. T3 suites coupled to Electron, the T3 server runtime, or a hosted service need a corresponding Atelier interface.

## Scenario audit

The [scenario ledger](backend-scenarios.tsv) audits 2,157 T3 source files across history and persistence, providers and RPC, Git, workspace files, terminal, desktop, MCP, interactive requests, attachment handling, provider discovery, and usage reporting. Each row cites the declaration line in the pinned source. A row can group cases with the same contract or track one facet of a test that exercises several contracts.

- `covered` identifies an existing Atelier test by file and name.
- `added` identifies a new Atelier test that passed locally.
- `needs-test` identifies the Atelier API for a scenario awaiting coverage.
- `missing-feature` identifies the T3-specific operation and the corresponding limit in Atelier.

The earlier syntax audit compared 490 existing Node and browser ports by normalizing imports. All 5,653 executable cases in those matched files passed. The ledger records the 3,786 source declarations and their matching local test declarations.

The inventory summarizes these statuses per upstream file. The 16,027 scenario groups include 7,242 with existing coverage, 657 covered by this migration, and 8,128 requiring a T3-specific feature. Several source scenarios can share an Atelier test. The totals for scenario rows and executable test cases count different things.

## Current migration

The verified Node port contains 668 files with 9,667 passing checks, including 1,574 React Compiler checks across the vendored web source files. The Chromium suite contains 241 files and 1,450 passing tests covering chat, editor, navigation, settings, pull requests, previews, and device controls. Atelier regressions cover model label retention, invalid height reports from a real HTML iframe, and project switching from the chat composer. Chromium skips the linked-issue UI in ChatView and two engine-specific assertions. Firefox verifies the pointer and keyboard focus rings when Escape closes the expanded image preview. WebKitGTK verifies upward timeline scroll when the pointer is over opaque embedded content in an unfocused iframe.

The migration adds 623 native Rust tests across the engine, adapter, and desktop suites. The backend audit covers chat history, edit forks, provider replay and settlement, MCP resource isolation, credential and question lifecycles, attachment streaming, desktop engine shutdown, preservation of real Git indexes, local file search, PTY and output lifecycle, and correlation of desktop and SDK replies during restarts. The 670 app unit and host wire checks include configuration broadcast and replay, shared preferences across restarts, bounded timeline reconstruction, and journal-backed message search. The packaged UI check exercises chat switching, long history during live updates, draft restoration, sending, Markdown copying, image paste and removal, and approval dispatch. The separate Linux native clipboard check pastes PNG and UTF-8 text with US and Russian layouts.

The 39 recovered attachment cases cover native TAR navigation and authorization retry, malformed UTF-8 recovery, virtual text scrolling, fonts, Mermaid and HTML preview, saved notebook outputs, RTF, and PDF assets. The asset tests caught an incorrect relative path to PDF.js font, map, and decoder files in the vendored UI. Native libraries omitted from the shipping UI still limit ZIP, SQLite, TIFF, HEIC, and some rich-document cases.

The latest batch exercises provider discovery and deadlines, private Git snapshots and patch paths, side-chat input ownership, history paging and transport backpressure, plus journal-backed usage by model, provider, time window, and distinct session. Native usage still uses the stored session journal and exposes unpriced token totals.

The workspace and attachment tests cover Git/workspace startup, provider limits and degraded discovery, and desktop recovery checks. Browser regressions exercise the PDF.js compatibility worker on actual PDFs and HTML fullscreen, renewed grants, and height restoration per environment and attachment. The PDF workspace tests reload the file while preserving the page, offset, and zoom.

Project and chat tests check file replacement, native adapter message and model handling, permission changes during reconnect, side-chat identity, and rejected queue appends. Its Markdown media tests verify the last decoded workspace image through a failed URL renewal, the current responsive image in gallery actions, and removal of retained pixels when access fails.

Additional workspace tests cover literal paths, local and remote refs, Claude and Kimi protocol frames, journal replay during deletion, persisted read markers and questions, and search index rebuilds. Browser variants verify focus return from image previews and the command palette, capture-phase shortcut observers, and chained trackpad gestures.

Native and history tests exercise external ref and status changes, file replacement, supervised provider processes, native session admission, archive and search across restarts, and paged tool settlement. Browser tests cover rejected color drafts, recovery after failed theme activation, and repainting after a custom palette or stylesheet changes.

Native workspace and composer tests cover exact Git patches and blobs, project path boundaries, native provider isolation and launch arguments, RTF and saved notebook parsing, and attachments during paste or stash restoration. Host replay tests cover visible and answerable requests during cold loading, attribution to the correct run, and request isolation across a provider disconnect. An acknowledged request stays completed after a disconnect even when its run can no longer be verified.

Additional cases verify independent Git file expansion, path and text preview fidelity, ordered assistant output, cold visit state and exact search after rebuilding the index. The browser checks `/side` with response context already in the draft and with a pasted image, recovery after a refused fork, scoped Usage price retries, and account limits popovers across removal and reinsertion.

The launch, workspace, and history cases cover separate provider phases, structured failures and catalog recovery, preservation after a refused settings save, queue settlement in either order, and exact message positions across plain and compressed journal rebuilds. Chromium verifies late preview replies for chats sharing tab IDs, device surface ownership, and immediate fallback when a device service is unavailable.

Additional Chromium cases cover interrupted-run retries, held queue release, route identity behind Settings and Usage, and focus ownership during Escape. Native fixtures verify attachment and resume admission, per-session archive bytes, failed update transfers followed by a valid retry, exact tool output boundaries, and a fresh search index rebuilt from intact journals.

The HTML preview tests cover cache ownership, expiry, eviction and navigation. Native tests exercise separate provider environments and diagnostic frames, persisted schedule updates, and exact cold chat history during parallel journal loads. Chromium verifies terminal focus while shortcut hints are visible and live panel bounds during a drag. The partial Git diff fixture flushes its initial layout before attempting to expand hidden context.

Additional provider and workspace tests check authentication before catalog launch, quota state and native framing, Git config recovery, image refresh, and profile preservation across workspace selection. Host tests verify late events after stopping a run, retry after a refused side-chat fork, and retained item positions. Chromium checks delayed disconnects, per-view refresh and per-registry queries, plus independent connection probes.

The settings and controls cases cover IME focus, duplicate draft commits, missing secret sources, nested dialog focus and palette mount ownership. New native checks verify staged-only Git status, image admission, isolated provider restarts and model metadata, cold journal notification ordering, and exact JSONL publication retry.

The rendering cases verify state ownership when a chat rename is interrupted by navigation, exact Markdown and CSV clipboard text, and video playback through URL changes and retries. Native checks exercise argv fidelity, engine startup recovery, MCP sibling routing, provider skill refresh, and byte preservation during index rebuild.

Provider settings cases cover duplicate submissions, failed account writes, independent sign-in state, debounced registry searches, and recovery of scoped favorites. Native coverage verifies release metadata and staging, literal image paths, restored Codex continuation, scoped attachments, and independent journal writes across an fsync failure.

Review and confirmation cases exercise focus and timeout cleanup, repeat and composition guards, access restoration, and drafts edited during a pending submission. Native cases cover workspace save retry, engine stderr isolation, successful output retained through EOF, partial quota parsing, and continued journal writes after a held synchronization fails.

The connection cases cover expiring and replaced password requests, streamed voice input through a typed ticket and local WebSocket transport, and concurrent custom theme file reads. Native tests cover scoped adapter cancellation, exact CRLF and rename patches, and independent history replay requests.

The recovery fixtures verify interrupted Pi tools and prompt acknowledgements, paged journal repair, saved snooze state on restart, exact characters in project filenames, and bounded sibling listings. Browser checks cover scoped update permissions, concurrent update completion, and named-view retry after a storage rejection.

The project startup fixture verifies paths with punctuation, percent-encoded-looking names, and Unicode. Native cases re-probe Codex after a missing companion returns, isolate telemetry sink failures, and cancel one attachment download while the other readers keep their versions. Browser cases cover same-number PR actions across environments and removal of rows while prefetch is pending or active.

The worktree and storage checks keep linked worktree indexes separate, retain older snapshots, and preserve a queued edit after a failed deletion. SDK fixtures verify fresh delivery after bounded stream backpressure and separate launch environments. Node cases keep stale navigation and dismissed version warnings scoped to their original environment.

The Office worker checks bound the ZIP central directory, reject over-budget embedded raster images before decoding, and recover with RTF after an unsupported archive. Native fixtures verify Codex initialization through stderr pressure, stderr diagnostics on early exit, SDK transport replacement, independent subprocess admission, and schedule journal retention.

The native SDK checks keep a sibling turn pending through cancellation and verify JSONL Unicode dispatch and EOF at three chunk sizes. Image tests retry one failed preview without replacing an independent cached image and keep desktop preview reads separate from insertion-order eviction.

The native checks verify that image revisions track file bytes even with unchanged metadata, subprocess reattachment reads the exact retained suffix, restored branches keep independent tool definitions, and credential replacement preserves both store permissions and peer values.

The recovery fixtures verify Git hunks with lines resembling diff headers, rejected queued credential writes during disposal, per-session telemetry retry without duplicate records, and stale chat settlement after a cold reopen.

The new browser speech cases hold an audio response during decoding and verify that both cancellation and revoked consent prevent an upload. Native checks verify failed snapshot staging, strict image bounds, and explicit recovery of a malformed saved projection checkpoint while a valid sibling stays intact.

The new native cases preserve existing workspace identity on reopen, keep local subprocess arguments and exit results scoped, and independently claim inherited inbox messages in each branch. The terminal checks discard held clipboard reads when terminal ownership or the active paste changes.

The release fixture rejects HTTP errors and error metadata before accepting a valid update. Native migration, credentials and diff fixtures preserve scoped state across reopen and retain exact hunk text. Two live HTML attachment documents report height independently.

The inventory covers the pinned app, package, native integration, and infrastructure test suites under `apps/`, `packages/`, `native/`, and `infra/`. Reference repositories, repository tooling, and evaluation harnesses have separate scopes. Each native mapping identifies the specific behavior it covers.
