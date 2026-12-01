# T3 tests in Atelier

Upstream revision: T3 Code `803f21f6a5211dd83ca26e02f7382a2396338bee`. The [MIT license](LICENSE-T3) applies to the imported tests and fixtures.

The tests import Atelier's sources under `ui/src/t3/base` using the production aliases. Paths and runtime imports were adapted to this checkout. Some assertions use Atelier's terminology or test its equivalent public behavior. Rust integration tests in the existing engine and desktop crates cover the corresponding native boundaries.

## Local checks

With Node.js 24 and the UI's locked dependencies installed, run from the repository root:

```sh
npm ci --prefix ui/tests/t3-port --ignore-scripts
npm run --prefix ui test:t3
npm --prefix ui/tests/t3-port run test:browser
npm --prefix ui/tests/t3-port run test:window
```

The browser suites use Chromium. Set `HOH_CHROMIUM` to an installed Chrome or Chromium executable as needed. The window test requires `ui/dist` from the same Atelier checkout. Use `HOH_T3_DIST` to point it at that build. The Vitest dependencies are locked separately from the shipping UI dependencies.

[Upstream inventory](inventory.tsv) records verified ports and work still needed. The backend mapping records comparable and indirect coverage in Rust, without treating those mappings as test-for-test equivalence. T3 desktop and server tests that assume Electron, Bun, SQLite, or an external hosted service need a corresponding interface before they can be executed in Atelier.

## Current migration

The verified port contains 633 Node test files with 7,485 passing tests and 23 Chromium test files with 54 passing tests. Eleven native Rust tests were added in the engine, adapter and desktop suites. The packaged UI check exercises long chat history, switching chats, restoring drafts, sending, and clipboard image preview.

The inventory includes 2,157 upstream files. A port status describes a runnable migrated file, while the native mappings describe specific equivalent assertions. Candidate files with unresolved failures remain outside the default suites. In particular, the upstream compiler coverage check reports diagnostics in `ProviderModelPicker.tsx` and `MicrophoneTest.tsx`, despite the current Atelier UI build succeeding.
