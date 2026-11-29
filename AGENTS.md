# Alexandrie Atelier

## Repository and product name

- The project moved from `alexandrie-dev/harness-over-harness` to
  `alexandrie-dev/alexandrie-atelier`. The canonical `origin` URL is
  `https://github.com/alexandrie-dev/alexandrie-atelier.git`.
- Use **Alexandrie Atelier** in project documentation and **Atelier** in the app.
  The engine and desktop commands are `hoh` and `hoh-desktop`. The app data
  identifier is `local.hoh.desktop`.
- On this machine, the main checkout is
  `/home/save/Alexandrie/HarnessOverHarness`. Linked worktrees share its Git
  remote configuration.

## GitHub publishing

- Push to the canonical HTTPS origin as GitHub user `nvrxq`. Use
  `nvrxq <92274250+nvrxq@users.noreply.github.com>` for commit author and
  committer. Keep the local push checks enabled.
- On this machine, the local Git configuration under
  `/home/save/.config/git/hoh-identity/` checks the authenticated GitHub account
  and the authors, committers, and co-authors in the full history of the
  branches and tags being pushed. The retired GitHub URL is rejected.
- The last `main` from the old GitHub repository was `14b64af36233`. Its full
  history is in
  `/home/save/Alexandrie/HoH-backups/main-14b64af36233.bundle` and is reachable
  locally at `refs/archive/harness-over-harness/main`. It contains
  `alunissagx` commits. For the initial push to Atelier, use a branch whose
  full history passes the identity check.

## Local checks and development

Run this project's tests, builds and browser checks locally.

Use the app's shared, themed Select or Menu for visible dropdowns. Do not ship
native HTML `select` controls in Atelier screens. Their OS-rendered white lists and
blue highlights break the app theme. Verify the opened popup and keyboard
interaction in the desktop window for new or changed pickers. See
[the design guide](docs/design-guide.md).

For an in-tree Rust plugin, use a separate author worktree. Discover the templates with
`hoh plugin templates --json`. If `hoh` is not on PATH, use
`cargo run --offline -p hoh -- plugin templates --json` from the checkout.

Use `hoh plugin new <id> --template tool --json`, edit the reported files and run
`hoh plugin test <id> --json`. The report gives the relevant file and a failure log when Cargo runs.
See [Plugin Creator](docs/plugin-creator.md) for the full loop and release indexing.
