# Codex app-server port notes

The adapter follows T3 Code's `CodexAdapterV2` and `CodexProvider`: `initialize`, `model/list`,
`account/read`, `thread/start` or `thread/resume`, `turn/start`, streaming `item/*` notifications,
server-initiated approval requests, and `turn/interrupt`.

The four access rows intentionally match T3 exactly. Authentication is never loaded by HoH;
the installed `codex` child inherits and owns its normal authentication environment.

## Managed permissions

Discovery uses `configRequirements/read` to publish the permitted Atelier modes. Each app-server
process also checks its requirements before opening or resuming a thread, and uses that policy for
the thread and its turns. A blocked preset can fall back to Supervised when allowed, with a
read-only sandbox if the policy requires it. When Supervised is unavailable, the user chooses an
allowed preset before sending. A native rejection that arrives after discovery keeps the provider's
diagnostic and asks the user to choose an allowed mode.
