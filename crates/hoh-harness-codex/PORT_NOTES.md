# Codex app-server port notes

The adapter follows T3 Code's `CodexAdapterV2` and `CodexProvider`: `initialize`, `model/list`,
`account/read`, `thread/start` or `thread/resume`, `turn/start`, streaming `item/*` notifications,
server-initiated approval requests, and `turn/interrupt`.

The four access rows intentionally match T3 exactly. Authentication is never loaded by HoH;
the installed `codex` child inherits and owns its normal authentication environment.

## Turn settings and lifecycle

The host captures Codex's `reasoningEffort` and `serviceTier` with the accepted prompt. The adapter
forwards the effort unchanged and forwards `serviceTier` only for `fast` or `ultrafast`. `default` and
unrecognized tiers are omitted. These are camel-case `turn/start` fields, matching this app-server
adapter's request contract.

An accepted `turn/start` is not considered open until `turn/started`. If that notification does not
arrive within the request timeout, the adapter clears the pending turn and emits one `TurnFailed`
event without replaying the submitted prompt. Terminal statuses are limited to `completed`,
`failed`, `interrupted`, and `cancelled`; other or missing statuses become protocol failures.
If Codex reports an error on an unsolicited interruption, the adapter passes that message
to the chat. An explicit Stop and a planned goal suspension keep their usual behavior.

Discovery exercises its read-only app-server methods. Because the adapter has no checked CLI
version range and discovery does not start a chat, a successful probe reports `Unknown` compatibility
rather than claiming a verified version. A missing required discovery method reports `Unsupported`;
timeouts and other probe failures remain `Unknown` with a retryable diagnostic.

## Managed permissions

Discovery uses `configRequirements/read` to publish the permitted Atelier modes. Each app-server
process also checks its requirements before opening or resuming a thread, and uses that policy for
the thread and its turns. A blocked preset can fall back to Supervised when allowed, with a
read-only sandbox if the policy requires it. When Supervised is unavailable, the user chooses an
allowed preset before sending. A native rejection that arrives after discovery keeps the provider's
diagnostic and asks the user to choose an allowed mode.

Full access keeps MCP elicitations enabled so the adapter can return the same
`accept` response as the Approve button for a verified active turn. Other modes,
including a managed fallback to Supervised, still ask the user. User questions
and secret requests follow their own paths.

## Subagents

The adapter records the children of the current thread from Codex collaboration items
and known child-thread notifications. Both `collabAgentToolCall` and `subAgentActivity`
are supported. The external harness journals those updates even between parent turns.
Verified child text and tool items are journaled separately by child thread, turn and item.
They can be opened from the parent timeline. Child token usage and turn boundaries stay out
of the parent conversation. Older journals retain the assignment and any reported result.
Process retirement records an interruption for any subagents still active in the journal.
An edited chat settles inherited active subagents at its fork boundary.
Cold recovery also settles active records left by an engine crash.

## Shared chat history

When Atelier restores a saved chat, it reads completed native turns after the last
turn recorded in the local journal. It imports the prompts and replies using the
read-only `thread/turns/list` summary, with `thread/read` as a fallback for older
Codex binaries. If the provider read fails, Atelier opens the saved journal.
A separate app-server can keep the thread's write lease while Atelier reads it. To send
a turn in Atelier, release the lease from the other application and retry.
