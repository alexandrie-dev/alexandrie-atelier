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

[Upstream inventory](inventory.tsv) records verified ports and work still needed. The [backend mapping](backend-mapping.md) identifies the Rust integration tests for comparable behaviors and documents the differences in their contracts. T3 suites coupled to Electron, the T3 server runtime, or a hosted service need a corresponding Atelier interface.

## Backend scenario audit

The [scenario ledger](backend-scenarios.tsv) audits 117 T3 source files across history and persistence, providers and RPC, Git and desktop, MCP, and interactive requests. Each row cites the declaration line in the pinned source. A row can group cases with the same contract or track one facet of a test that exercises several contracts.

- `covered` identifies an existing Atelier test by file and name.
- `added` identifies a new Atelier test that passed locally.
- `needs-test` identifies the Atelier API for a scenario awaiting coverage.
- `missing-feature` identifies the T3-specific operation and the corresponding limit in Atelier.

The inventory summarizes these statuses per upstream file. Several source scenarios can share an Atelier test. The totals for scenario rows and executable test cases count different things.

## Current migration

The verified Node port contains 667 files with 9,647 passing checks, including 1,574 React Compiler checks across the vendored web source files. The Chromium suite contains 236 files and 1,271 passing tests covering chat, editor, navigation, settings, pull requests, previews, and device controls. Atelier regressions cover model label retention, invalid height reports from a real HTML iframe, and project switching from the chat composer. The four explicit skips cover two ChatView scenarios, pointer-focus restoration in the expanded image preview, and pointer hover in an embedded timeline frame. The test files and inventory record the reasons.

The migration adds 308 native Rust tests across the engine, adapter, and desktop suites. The backend audit covers chat history, edit forks, provider replay and settlement, MCP resource isolation, credential and question lifecycles, attachment streaming, desktop engine shutdown, and preservation of real Git indexes. The 581 app unit and host wire checks include configuration broadcast and replay, shared preferences across restarts, bounded timeline reconstruction, and journal-backed message search. The packaged UI check exercises chat switching, long history during live updates, draft restoration, sending, Markdown copying, image paste and removal, and approval dispatch. The separate Linux native clipboard check pastes PNG and UTF-8 text with US and Russian layouts.

The inventory includes 2,157 upstream files. Each native mapping covers specific behaviors. Candidate files with unresolved failures remain outside the default suites.
