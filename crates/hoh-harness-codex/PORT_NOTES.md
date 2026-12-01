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

## Subagents

The adapter records the children of the current thread from Codex collaboration items
and known child-thread notifications. Both `collabAgentToolCall` and `subAgentActivity`
are supported. The external harness journals those updates even between parent turns.
Child tool output, token usage, and turn boundaries stay out of the parent conversation.
Process retirement records an interruption for any subagents still active in the journal.
An edited chat settles inherited active subagents at its fork boundary.
Cold recovery also settles active records left by an engine crash.
