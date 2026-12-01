# T3 backend mapping (803f21f6 → Atelier a0d67bd6a)

Classification is per file, not a claim that every assertion is equivalent. Direct = comparable public behavior covered in Atelier; indirect = related behavior covered under a different model; gap = no mapped implementation or coverage confirmed. This is a working inventory, not a complete migration audit.

The [scenario ledger](backend-scenarios.tsv) records the source lines, existing or added Atelier tests, and contract gaps for 117 audited source files.

Atelier references: `crates/hoh-settings/tests/settings.rs`, `crates/hoh-workspace/tests/workspace.rs`, `crates/hoh-session-persistence-jsonl/tests/jsonl.rs`, `generation.rs`, `review_regressions.rs`, `crates/hoh-llm/tests/{service,topology}.rs`, `crates/hoh-llm-openai/tests/{request,probe}.rs`.

## project

| T3 test | Classification and mapping |
| --- | --- |
| `project/AgentSessionImporter.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/AgentSessionJson.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/AgentSessionScanner.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/ManagedProjectFolders.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/ProjectCloneTracker.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/ProjectEnrichmentService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/ProjectFaviconResolver.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/ProjectMutation.test.ts` | Indirect — workspace registry create, canonical identity, rename/delete, persistence and recovery in `hoh-workspace/tests/workspace.rs`; project semantics differ. |
| `project/ProjectService.deletion.test.ts` | Indirect — `hoh-workspace/tests/workspace.rs` checks independent nested registrations, failed deletion and retry after restart, and removal of a linked worktree registration while preserving the checkout. The JSON and SQLite backend suites check isolated project-record removal and recovery. Atelier owns registrations and leaves the checkout on disk. |
| `project/ProjectService.test.ts` | `hoh-working-directory/tests/working_directory.rs` — Comparable project-scoped recovery for a session whose cwd disappears, while another session keeps its cwd and independent history. |
| `project/ProjectSetupScriptRunner.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/RepositoryIdentityResolver.test.ts` | Indirect — `hoh-workspace/tests/workspace.rs` checks canonical directory identity on reopen, symlink retargeting, concurrent registration of aliases and real paths, and distinct whitespace-sensitive paths. Atelier identifies registered directories by canonical path. |
| `project/T3ProjectFileLoader.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/WorktreeSetupTracker.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `project/worktreeContainer.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |

## workspace

| T3 test | Classification and mapping |
| --- | --- |
| `workspace/IgnorePatterns.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `workspace/WorkspaceEntries.test.ts` | `apps/hoh/tests/window_executor.rs` — Native workspace RPC tests cover nested, ignored, symlink and normalized queries. Native Git snapshots also verify a literal path containing pathspec metacharacters. |
| `workspace/WorkspaceFileSystem.test.ts` | `hoh-tool-fs/tests/integration.rs` — Native file tools reject undecodable text and keep authorization scoped to observed file identity. Composition tests verify a retargeted in-workspace alias needs a fresh read before overwrite. |
| `git/GitManager.test.ts` | `hoh-workspace-changes/src/tests.rs` covers linked-worktree isolation. `apps/hoh-desktop/src/git_workspace/local.rs` checks divergent branch counts, remote default selection, disambiguated remote refs, and preservation of dirty and staged changes during reads. |
| `git/GitWorkflowService.test.ts`, `vcs/GitVcsDriverCore.test.ts` | Indirect — `apps/hoh-desktop/src/git_workspace/local.rs` exercises branch identification and paged search across local and remote refs, attached and detached states, local upstreams, and real diff previews. T3's all-namespace exact lookup and workflow mutations are separate contracts. |
| `vcs/GitVcsDriver.test.ts` | `hoh-workspace-changes/src/tests.rs` exercises real SHA-256, split indexes, ignored and unreadable files, matching cached file timestamps, and snapshots with missing or malformed indexes. Named checkpoint creation and restore have separate semantics in T3. |
| `workspace/WorkspacePaths.test.ts` | `hoh-tool-fs/tests/real_composition.rs` — Comparable sandbox refusal after a previously observed symlink is retargeted outside its workspace. |
| `workspace/WorkspaceSearchIndex.test.ts` | Direct for cached vs live traversal and invalidation after changed entries in `hoh-file-reference-local/tests/search.rs`. Atelier omits symlinks and does not implement the upstream content index here. |

## assets

| T3 test | Classification and mapping |
| --- | --- |
| `assets/AttachmentUpload.test.ts` | Direct for staging cleanup on cancellation and preservation of a concurrent committed copy in `hoh-attachment-local/tests/file_store.rs`. The signed HTTP upload protocol differs. |

## persistence

| T3 test | Classification and mapping |
| --- | --- |
| `persistence/DatabaseMaintenance.test.ts` | Indirect — safe failure and retry of stale generation publication in `hoh-session-persistence-jsonl/tests/generation.rs`. T3 maintains SQLite, Atelier preserves immutable JSONL generations. |
| `persistence/DatabaseStorage.test.ts` | Gap — T3 SQLite schema/migration-specific; Atelier JSONL generation/migration is a different storage model. |
| `persistence/Errors.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/016_CanonicalizeModelSelections.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/024_BackfillProjectionThreadShellSummary.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/025_CleanupInvalidProjectionPendingApprovals.test.ts` | `hoh-user-questions/tests/projection_lifecycle.rs` — Related stale state recovery: an obsolete question checkpoint is discarded and live pending requests are reconstructed. T3 uses an approval migration. |
| `persistence/Migrations/026_CanonicalizeModelSelectionOptions.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/027_028_ProviderInstanceIdColumns.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/031_AuthAuthorizationScopes.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/046_RepairAutomaticSettlementTimestamps.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/049_ProjectionThreadsActiveOrderKey.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/050_ProjectionThreadPullRequests.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/051_ProjectionThreadMessageContext.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/054_ProjectionThreadsAutoSettleDisabledAt.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/055_OrchestrationV2.application-event-source.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/057_ScheduledTaskWebhooks.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/063_DropUnusedV1Projections.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/064_CanonicalizeThreadPullRequestLinks.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/066_RepairClientSettlementTimestamps.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/069_ThreadMessageSearch.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/077_RepairBooleanSettledOverride.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/081_ProjectionMessageSearchText.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/085_TurnItemCounts.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/086_QueuedTurnInputIndex.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/087_ProjectionProjectsCustomTitle.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/094_TurnItemMessageOrdinalIndex.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/095_TurnItemInlineWorkOutput.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations/096_RepairStaleTitleRegeneration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Migrations.test.ts` | Gap — T3 SQLite schema/migration-specific; Atelier JSONL generation/migration is a different storage model. |
| `persistence/OrchestrationEventStore.sequence.test.ts` | Direct for scoped sequence independence and rejection of a gap without disturbing another journal in `hoh-session-query-sqlite/tests/t3_persistence_rebuild.rs`. Atelier journals are per-session rather than global. |
| `persistence/OrchestrationEventStore.test.ts` | Indirect — JSONL append, ordering, reopen, corruption and rollback in `hoh-session-persistence-jsonl/tests/jsonl.rs`; storage models differ. |
| `persistence/RepositoryErrorCorrelation.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `persistence/Sqlite.test.ts` | Gap — T3 SQLite schema/migration-specific; Atelier JSONL generation/migration is a different storage model. |
| `persistence/initializeV2Database.test.ts` | Gap — T3 SQLite schema/migration-specific; Atelier JSONL generation/migration is a different storage model. |
| `persistence/reconcileV2PreviewMigration.test.ts` | Gap — T3 SQLite schema/migration-specific; Atelier JSONL generation/migration is a different storage model. |

## provider

| T3 test | Classification and mapping |
| --- | --- |
| `provider/AcpRegistryProbe.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/AgentContextBudget.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `provider/AntigravityAuth.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/AntigravityInstallation.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/AntigravityProvider.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/ClaudeCapabilitiesProbe.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/ClaudeCodeModelRoutes.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/ClaudeModelCatalog.test.ts` | Indirect — adapter registration/discovery/metadata in `hoh-llm/tests/{service,topology}.rs`; T3 provider instance semantics differ. |
| `provider/CodexChatGptAuth.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexChatGptModels.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexChatGptSessionLock.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexDeveloperInstructions.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexInstallation.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexManagedErrors.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexManagedRuntime.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexMcpElicitation.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `textGeneration/CodexTextGeneration.test.ts` | `hoh-harness-codex/tests/codex.rs` — Comparable native Codex image input, including mixed text and image-only prompts on a resumed thread with the original native ID. |
| `provider/CodexProvider.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/CodexThreadRevert.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/AntigravityDriver.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/AntigravitySkills.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/ClaudeExecutable.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/ClaudeHome.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/ClaudeMaintenance.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/ClaudeSkillDispatch.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/ClaudeSkills.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/CodexDriver.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/CodexHomeLayout.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/antigravityUsageReader.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/claudeUsage.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/Drivers/codexUsage.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/EventNdjsonLogger.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `provider/GrokProvider.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/KiroProvider.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/ModelManifest.test.ts` | Indirect — adapter registration/discovery/metadata in `hoh-llm/tests/{service,topology}.rs`; T3 provider instance semantics differ. |
| `provider/OpenCode2Client.events.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/ProviderAuthService.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/ProviderCredentialStore.test.ts` | `hoh-credentials-local/tests/records.rs` — Comparable provider-key isolation, redacted metadata, durable deletion and surviving sibling credentials across restart. |
| `provider/ProviderInstallationGate.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/ProviderInstanceRegistry.test.ts` | Indirect — adapter registration/discovery/metadata in `hoh-llm/tests/{service,topology}.rs`; T3 provider instance semantics differ. |
| `provider/ProviderInstanceRegistryHydration.test.ts` | Indirect — adapter registration/discovery/metadata in `hoh-llm/tests/{service,topology}.rs`; T3 provider instance semantics differ. |
| `provider/ProviderOrchestrationAdapterInfrastructure.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `provider/ProviderRegistry.test.ts` | Indirect — adapter registration/discovery/metadata in `hoh-llm/tests/{service,topology}.rs`; T3 provider instance semantics differ. |
| `provider/TurnTokenUsage.test.ts` | Direct for cumulative usage deduplication, late prior-turn notifications and retry after malformed updates in `hoh-session-stats/tests/recorded_streams.rs`. |
| `provider/acp/AcpJsonRpcConnection.test.ts` | `hoh-harness-kimi/tests/kimi.rs` covers new and resume setup, exact model and effort settings, malformed-frame retirement, replay before load acknowledgement, cancellation and the next valid turn, startup exit, and independent process stop. |
| `provider/acp/AcpSessionRuntime.processTree.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/acp/AntigravityAcpSupport.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/acp/AntigravityChildWork.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/acp/AntigravityEditLocation.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/acp/AntigravityProtocol.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/acp/AntigravitySessionFiles.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/acp/AntigravityTurnOutcome.test.ts` | `hoh-harness-claude/tests/claude.rs` — Comparable failed-turn isolation through three error classes followed by successful turns on the same live Claude session. Antigravity wire and auth contracts differ. |
| `provider/antigravityAuthSupport.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/antigravityCallback.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/antigravityCliRelease.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/antigravityUsageLimits.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/claudeResetCredits.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/claudeUsageLimits.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/codexLaunchArgs.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/codexModelCatalog.test.ts` | Indirect — adapter registration/discovery/metadata in `hoh-llm/tests/{service,topology}.rs`; T3 provider instance semantics differ. |
| `provider/codexUsageLimits.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/providerCompatibility.test.ts` | Indirect — adapter registration/discovery/metadata in `hoh-llm/tests/{service,topology}.rs`; T3 provider instance semantics differ. |
| `provider/providerInstallation.test.ts` | Gap — T3-specific CLI, authentication or protocol; no equivalent established. |
| `provider/providerMaintenanceCommandCoordinator.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `provider/providerMaintenanceRunner.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `provider/providerStatusCache.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `provider/resetCreditCoordinator.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `provider/userInputAttachments.test.ts` | `hoh-sdk-jsonrpc-server/tests/user_questions.rs` verifies that typed responses preserve exact text and ignore unknown attachment fields at the native question boundary. T3 additionally delivers uploaded attachments through provider-specific routes. |

## orchestration-v2

| T3 test | Classification and mapping |
| --- | --- |
| `orchestration-v2/Adapters/AcpAdapterV2.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/AcpRegistryAdapterV2.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/AntigravityAdapterV2.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/ClaudeAdapterV2.test.ts` | `hoh-harness-claude/tests/claude.rs` exercises native refusal and error settlement, streamed usage, and termination of the owned subprocess range. The ledger records the separate T3 SDK behavior. |
| `orchestration-v2/Adapters/ClaudeAgentSdkQueryRunner.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/ClaudeTaskOutputTail.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/CodexAdapterV2.test.ts` | `hoh-harness-codex/tests/codex.rs` exercises native streamed text and usage, request IDs, error recovery, and file-change events with current and legacy kind formats. |
| `orchestration-v2/Adapters/FxAdapterV2.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/GrokAdapterV2.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/KiroAdapterV2.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/OpenCode2AdapterV2.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Adapters/claudeWorkflowProgress.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/AttachmentClaims.test.ts` | Direct for image count and byte preflight, validation before writing, and retaining old objects after rejection in `hoh-attachment-local/tests/index.rs`. Atelier persists deduplicated objects and distinct display references rather than pending file copies. |
| `orchestration-v2/BackgroundWorkStop.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/CheckpointCaptureService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/CheckpointRestoreSafety.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/CheckpointRollbackService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/CheckpointScopeOwnership.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/CheckpointService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ClaudeAutomaticDelivery.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/CommandOutputHub.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/CommandPolicy.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ContextHandoffBudget.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ContextHandoffService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/DelegatedCompletionDelivery.test.ts` | `hoh-subagent/tests/settlement_notice.rs` — Comparable exact-once parent notices for independently settled children, and Caller/Parent delivery behavior. Atelier uses session notices and returned results. |
| `orchestration-v2/DispatchModeLimit.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/EffectWorker.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/EventSink.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/FoundationPersistence.test.ts` | Direct for independent writers, paginated raw/Zstd journal catch-up, and equivalent SQLite index rebuild in `hoh-session-query-sqlite/tests/t3_persistence_rebuild.rs`. Bounded replay is also covered by JSONL and session projection cache suites. |
| `orchestration-v2/GuestShare.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/IdleCompaction.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/LiveStreamBudget.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/NativeChildWorkQuery.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/OpenCode2OrchestratorV2.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Orchestrator.control-reads.test.ts` | Direct for reading updated session summaries from a cold process without starting the provider in `hoh-sdk-jsonrpc-server/tests/t3_history_matrix.rs`. |
| `orchestration-v2/Orchestrator.migration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/Orchestrator.receipt-race.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ProjectCommands.test.ts` | Direct for canonical root uniqueness after a restart in `hoh-workspace/tests/workspace.rs`. |
| `orchestration-v2/ProjectSettingsUpgrade.integration.test.ts` | Indirect — `hoh-storage-sqlite/tests/sqlite_backend.rs` and `hoh-storage-json/tests/json_backend.rs` verify independent settings updates, corruption and repair in durable project units or records across reopen. T3's service-level settings upgrade remains unmapped. |
| `orchestration-v2/ProjectStore.test.ts` | Direct for durable rename, deletion, recreation and recovery after a failed write in `hoh-workspace/tests/workspace.rs`. |
| `orchestration-v2/ProjectionControlReads.test.ts` | Indirect — workspace registry persistence and recovery; T3 project command semantics differ. |
| `orchestration-v2/ProjectionMaintenance.test.ts` | Indirect — seven checkpoint boundaries in `hoh-session-projection/tests/registry.rs` reconstruct the same final state from saved cells and the durable tail. T3's SQL projection retention is separate. |
| `orchestration-v2/ProjectionRecovery.test.ts` | `hoh-session-persistence-jsonl/tests/jsonl.rs` verifies observation and repair of four damaged-tail forms and isolation of a committed corruption. `hoh-session-projection/tests/registry.rs` verifies replay after checkpoints at every tested cut. |
| `orchestration-v2/ProjectionSettlement.test.ts` | Indirect — workspace registry persistence and recovery; T3 project command semantics differ. |
| `orchestration-v2/ProjectionStore.test.ts` | `hoh-user-questions/tests/projection_lifecycle.rs` — Comparable long pending question replay, session scoping of duplicate native call IDs and equivalent checkpoint/tail restore. |
| `orchestration-v2/ProviderAdapterRegistry.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes and disposal. |
| `orchestration-v2/ProviderCommitBatch.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ProviderContinuationService.test.ts` | Indirect — native crash, retry and cold reopen preserve the session in `apps/hoh/tests/window_executor.rs`. T3 provider lookup and projection differ. |
| `orchestration-v2/ProviderEventIngestor.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ProviderRuntimeRecoveryService.regression.test.ts` | Indirect — JSONL reopen, torn record recovery, revisions and rollback; T3 projection/event architecture differs. |
| `orchestration-v2/ProviderRuntimeRecoveryService.test.ts` | Indirect — JSONL reopen, torn record recovery, revisions and rollback; T3 projection/event architecture differs. |
| `orchestration-v2/ProviderSessionManager.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ProviderSessionTransitionPolicy.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ProviderSwitchService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ProviderTurnControlService.test.ts` | `hoh-user-approval/tests/host.rs` — Comparable request scoping and independent reply/cancel lifecycle. Atelier verifies authenticated host decisions on the owning session. |
| `orchestration-v2/ProviderTurnStartService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/PullRequestSyncReactor.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/QueuedRunOrder.test.ts` | Direct for manual turn order across journal reconstruction and step-before-turn claim delivery in `hoh-agent-loop/tests/inbox.rs`. Atelier has independent step and turn queues. |
| `orchestration-v2/RemoteDelegatedTask.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RestartBackgroundNote.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RestartContinuation.test.ts` | `hoh-sdk-jsonrpc-server/tests/resume.rs` — Native SDK preserves admitted history and repairs an interrupted turn once across two restarts. A Codex subprocess test also covers retrying the same thread binding explicitly after a transient rejection. |
| `orchestration-v2/RunCompletionReads.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RunExecutionService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RunFinalizationQueue.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RunFinalizationService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RunMetrics.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RuntimePolicy.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/RuntimeRequestService.test.ts` | Direct for session scoping and answer validation in `hoh-sdk-jsonrpc-server/tests/{approval,user_questions}.rs`. Atelier addresses live requests directly. |
| `orchestration-v2/SelectionRestart.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ShellStream.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/SteeringCompletion.integration.test.ts` | Direct for followup admission, ordered exactly-once history after reconnect, and another session proceeding independently in `hoh-sdk-jsonrpc-server/tests/t3_queued_input.rs`. Atelier queues next-turn prompts. |
| `orchestration-v2/SubagentProjection.test.ts` | Indirect — workspace registry persistence and recovery; T3 project command semantics differ. |
| `orchestration-v2/ThreadDeletion.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ThreadFind.test.ts` | `hoh-session-query-sqlite/tests/t3_persistence_rebuild.rs` verifies removal of deleted sessions from search without removing siblings, and uses the search hit sequence to recover the surrounding history. |
| `orchestration-v2/ThreadFork.execution.test.ts` | `hoh-sdk-jsonrpc-server/tests/t3_fork_controls.rs` verifies that the replacement follows the copied prefix without replaying the edited input, and that unrelated input and both histories survive the edit and subsequent reopen. |
| `orchestration-v2/ThreadForkService.test.ts` | `hoh-sdk-jsonrpc-server/tests/t3_fork_controls.rs` exercises stable edit and side-chat boundaries, active-source rejection, and independent title state. |
| `orchestration-v2/ThreadIssueService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ThreadLaunchService.test.ts` | Direct for rejected initial queries and prompts in `hoh-sdk-jsonrpc-server/tests/t3_request_admission.rs`. Checks 23 malformed field combinations and retries. |
| `orchestration-v2/ThreadLiveEventCoalescer.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ThreadManagementService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ThreadMessageIntake.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ThreadPullRequestService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ThreadSearch.test.ts` | Direct for native scoped SQL paging, rank, replacement and live changes in `hoh-session-query-sqlite/tests/sqlite.rs`. Window-host wire tests cover Unicode quotes, visible labels, best-match ranking and suppression of partial replies in `ui/tests/hoh-host/t3-thread-search.test.mjs`. |
| `orchestration-v2/ThreadSettlementService.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/ThreadStop.test.ts` | `hoh-sdk-jsonrpc-server/tests/t3_history_matrix.rs` verifies that a late cancel preserves the completed turn and the next turn. The ledger records additional cases and their API differences. |
| `orchestration-v2/ThreadStream.test.ts` | Direct for history replay across live and cold reads in `hoh-sdk-jsonrpc-server/tests/t3_history_matrix.rs` and reader reconnect in `tests/window.rs`. |
| `orchestration-v2/ThreadTitleRegenerationService.test.ts` | Direct for title kind precedence, idempotent retry, superseded regeneration and durable title state in `hoh-sdk-jsonrpc-server/tests/t3_title_metadata.rs`. Atelier uses title kinds and sequence preconditions. |
| `orchestration-v2/ThreadTransportPerformance.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/TurnItemPositionStore.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/TurnStartReads.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/UsageLimitRecoveryWorker.test.ts` | Indirect — JSONL reopen, torn record recovery, revisions and rollback; T3 projection/event architecture differs. |
| `orchestration-v2/UserFacingErrors.test.ts` | Direct for native crash, secret masking and successful retry in `apps/hoh/tests/window_executor.rs`. |
| `orchestration-v2/WireProjection.test.ts` | Indirect — workspace registry persistence and recovery; T3 project command semantics differ. |
| `orchestration-v2/WorktreeBranchSync.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/assistantStreaming.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/boundedSnapshotTransport.test.ts` | Direct for opt-in bounded and legacy subscriber behavior and independent disconnect in the window host. Atelier has no T3 compact ID/body deduplication in this transport. See `ui/tests/hoh-host/t3-bounded-timeline.test.mjs`. |
| `orchestration-v2/http.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/legacy/LegacyV1Cutover.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/legacy/LegacyV1ThreadImporter.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/modelSwitch.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/pullRequestWatch.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/runtimeLayer.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/AcpRegistryReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/ClaudeReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/CodexReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/CursorReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/FxReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/GrokReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/KiroReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/MuseReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/OpenCode2PendingSnapshots.evidence.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/OpenCodeReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/OrchestratorReplayRecovery.integration.test.ts` | Indirect — JSONL reopen, torn record recovery, revisions and rollback; T3 projection/event architecture differs. |
| `orchestration-v2/testkit/OrchestratorReplayRestartBackgroundNote.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/PiReplayFixtures.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/ProviderReplayHarness.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/ProviderSwitch.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/testkit/ThreadFork.integration.test.ts` | Direct for edit and side-chat boundaries and persistence across reopen in `hoh-external-harness/tests/harness.rs`. Atelier seeds individual native sessions. |
| `orchestration-v2/testkit/ThreadMergeBack.integration.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/threadHistoryPaging.test.ts` | Direct for native cursor and tail reads in `hoh-sdk-jsonrpc-server/tests/t3_history_matrix.rs`; Atelier returns an empty page for a cursor ahead of the history. The window host checks reconstruction, stable cursors after append, and unanswered controls in `ui/tests/hoh-host/t3-bounded-timeline.test.mjs`. |
| `orchestration-v2/toolOutputImageBytes.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/workflowAgentAnswers.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/workflowAgentTranscript.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |
| `orchestration-v2/workflowScriptQuery.test.ts` | Gap — no equivalent established; inspect feature and assertions individually. |

## terminal

| T3 test | Classification and mapping |
| --- | --- |
| `terminal/NodePtyAdapter.test.ts` | Direct for observable immediate exits and a stable exit result after output drains in `hoh-subprocess-local/tests/terminal.rs`. T3 also covers Windows-specific node-pty handoff. |
| `terminal/nodePtyFlushDataAndCleanUp.test.ts` | Direct for preserving the complete native output at exit, including multi-byte text across read sizes, in `hoh-subprocess-local/tests/terminal.rs`. |
| `terminal/Manager.test.ts` | `hoh-subprocess-local/tests/terminal.rs` — Real PTYs verify independent input and grids, closing only one terminal, fresh output on reopen, executable failure followed by a valid scoped launch, and stable foreground signal results. T3 additionally tracks named shared views. |

## MCP

| T3 test | Classification and mapping |
| --- | --- |
| `mcp/AcpMcpStdioBridge.test.ts` | Direct for malformed stdio peer failure, isolation from a healthy sibling, cancellation of concurrent probes, and tool routing through replacement and removal in `hoh-mcp-manager/tests/manager.rs`. Atelier covers the native MCP manager without an ACP relay. |
| `mcp/McpInvocationContext.test.ts`, `mcp/McpToolAccess.test.ts` | `hoh-mcp-resources/tests/resources.rs` exercises caller scope isolation, disposal, and the requirement for an owning agent when a globally discoverable tool addresses a private provider. Atelier uses scoped agent trees in place of T3’s thread-bound MCP credentials. |
| `mcp/threadAccess.test.ts`, `mcpApps/McpAppRequests.test.ts` | Indirect — `hoh-mcp-resources/tests/resources.rs` checks that all three resource operations admit the owning tree and reject a separate tree. |
| `mcp/McpSessionRegistry.test.ts` | Indirect — removing a nested resource provider restores the nearest ancestor binding while preserving sibling routes. |
| `mcp/McpToolAccess.race.test.ts` | `hoh-mcp-resources/tests/resources.rs` verifies that admitted reads and listings remain bound to their provider during replacement, new requests use the replacement, and sibling routes stay independent. T3's tool permission recheck has distinct semantics. |
| `mcp/advertisedJsonSchema.test.ts` | `hoh-mcp-client/src/output_schema.rs` checks required nullable fields, tagged union variants and exact enum value types. |
| `mcp/TaskCancelNativeSubagent.integration.test.ts`, `mcp/OrchestratorMcpToolkit.integration.test.ts` | `hoh-subagent` and `hoh-subagent-spawn-in-process` verify owned-tree cancellation, parent settlement, and result isolation. The T3 remote command and event contracts are tracked separately in the ledger. |

## Scheduled tasks

| T3 test | Classification and mapping |
| --- | --- |
| `scheduledTasks/ScheduledTaskService.schedule.test.ts` | `hoh-schedule/tests/service.rs` verifies stale edits after delete and restart, and checks paging in due-time order throughout pause and resume. It and `hoh-schedule/src/service.rs` show that equivalent fractional-second formats preserve even an already-due daily occurrence. Atelier issues fresh IDs on create and sorts active tasks by the next due time. |
| `scheduledTasks/ScheduledTaskService.interval.test.ts` | `hoh-schedule/tests/service.rs` verifies that invalid past one-off creates and edits leave storage intact. `hoh-schedule/src/service.rs` verifies that a due one-off dispatches once and remains available as an ended task until cleanup. |
| `scheduledTasks/ScheduledTaskService.test.ts` | `hoh-schedule/src/service.rs` exercises manual dispatch of a paused task, immutable delivery prompt history after edits, and a refused dispatch followed by a successful retry. Atelier records acknowledged delivery receipts. |

## desktop

| T3 test | Classification and mapping |
| --- | --- |
| `app/DesktopAppActivation.test.ts` | Indirect — message and request isolation across engine transport generations in `apps/hoh-desktop/tests/bridge.rs`. The activation socket is specific to T3. |
| `backend/DesktopBackendManager.test.ts` | `apps/hoh-desktop/tests/lifecycle.rs` verifies startup permission diagnostics, stopping with a pending request, and replacing a live engine while settling its requests without replay. |
| `electron/ElectronShell.test.ts` | Direct for opener admission in `apps/hoh-desktop/tests/opener.rs`, applying Atelier’s HTTP-only policy to T3’s custom schemes. |

## Server settings

| T3 test | Classification and mapping |
| --- | --- |
| `serverSettings.test.ts` | Direct in part — live settings updates, revision conflict/concurrency, secret redaction, external edits and malformed-file recovery in `hoh-settings/tests/settings.rs`; provider migration and secret-store flows remain gaps. |
## Provider packages

| T3 test | Classification and mapping |
| --- | --- |
| `packages/provider-acp/src/server/clientPolicy.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp/src/server/clientTerminals.test.ts` | `hoh-subprocess-local/tests/terminal.rs` verifies that independent native PTYs retain their own working directories and environment. T3 also routes terminals through a provider session interface. |
| `packages/provider-acp/src/server/elicitationForm.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp/src/server/mcpOverAcpBridge.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp/src/server/nativeLogging.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp/src/server/runtimeModel.test.ts` | `hoh-llm/tests/service.rs` covers metadata discovery. The native Kimi subprocess matrix in `hoh-harness-kimi/tests/kimi.rs` verifies model and effort selection, capability errors, and recovery after a rejected selection. |
| `packages/provider-acp/src/server/sessionConfig.test.ts` | `hoh-harness-kimi/tests/kimi.rs` exercises native ACP session configuration over stdio, including explicit versus default model and effort values. T3 also covers provider-specific option schemas. |
| `packages/provider-acp/src/server/stderr.test.ts` | `hoh-external-harness/src/supervisor.rs` verifies that both streamed stderr and retained diagnostics redact complete provider keys and header values, including hyphens and underscores. |
| `packages/provider-acp-registry/src/server/AcpRegistryRuntimeCoordinator.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp-registry/src/server/AcpRegistrySupport.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp-registry/src/server/auth.test.ts` | Gap — provider-specific authentication; no matching implementation confirmed. |
| `packages/provider-acp-registry/src/server/authenticationState.test.ts` | Gap — provider-specific authentication; no matching implementation confirmed. |
| `packages/provider-acp-registry/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-acp-registry/src/server/kimiAcp.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp-registry/src/server/mcpTransport.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-acp-registry/src/server/opencodeAcp.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/ModelCatalog.test.ts` | Indirect — `hoh-llm/tests/service.rs` provider/model metadata discovery; provider-specific catalog policy unconfirmed. |
| `packages/provider-core/src/server/ProviderLatestVersions.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/attachmentPrompt.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/collectStreamText.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/failure.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/instanceEnvironment.test.ts` | `hoh-credentials-local/tests/local.rs` — Comparable credential precedence across project switches and restart. Stored values win until unset, after which the current project environment is used. |
| `packages/provider-core/src/server/maintenanceResolver.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/managedProvider.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/mcpSession.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/mcpToolPresentation.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/notification.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/orchestrationInstructions.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/processGroup.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/providerAuthFlow.test.ts` | Gap — provider-specific authentication; no matching implementation confirmed. |
| `packages/provider-core/src/server/runtimeInstructions.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/snapshotProbe.test.ts` | Indirect — `hoh-llm/tests/service.rs` provider/model metadata discovery; provider-specific catalog policy unconfirmed. |
| `packages/provider-core/src/server/subagentProjection.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/textGenerationOperations.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/textGenerationPrompts.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/textGenerationUtils.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/threadTitleContext.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-core/src/server/usageLimits.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/CursorAgentSdk.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/CursorSdk.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/CursorSdkCatalog.test.ts` | Indirect — `hoh-llm/tests/service.rs` provider/model metadata discovery; provider-specific catalog policy unconfirmed. |
| `packages/provider-cursor/src/server/accountCache.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/accountUsage.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/adapter.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-cursor/src/server/auth.test.ts` | Gap — provider-specific authentication; no matching implementation confirmed. |
| `packages/provider-cursor/src/server/credentialStore.test.ts` | Gap — provider-specific authentication; no matching implementation confirmed. |
| `packages/provider-cursor/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-cursor/src/server/sdk.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/sdkModel.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/skills.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/status.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-cursor/src/server/textGeneration.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/transportFailure.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-cursor/src/server/usageLimits.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-fx/src/server/acpSupport.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-fx/src/server/adapter.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-fx/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-fx/src/server/maintenance.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-fx/src/server/skills.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-fx/src/server/status.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-grok/src/server/acpSupport.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-grok/src/server/adapter.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-grok/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-grok/src/server/skills.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-grok/src/server/usage.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-grok/src/server/xaiAcpExtension.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-kiro/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-muse/src/server/adapter.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-muse/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-muse/src/server/itemPresentation.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-muse/src/server/maintenance.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-muse/src/server/modelCatalog.test.ts` | Indirect — `hoh-llm/tests/service.rs` provider/model metadata discovery; provider-specific catalog policy unconfirmed. |
| `packages/provider-muse/src/server/protocol.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-muse/src/server/sdk.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-muse/src/server/status.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-muse/src/server/textGeneration.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-muse/src/server/usage.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-muse/src/server/usageLimits.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/OpenCodeRuntime.cliParsers.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/OpenCodeRuntime.environment.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/OpenCodeRuntime.inventory.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/OpenCodeRuntime.permissions.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/OpenCodeServerLedger.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/OpenCodeServerOwner.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/adapter.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-opencode/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-opencode/src/server/openCode2Catalog.test.ts` | Indirect — `hoh-llm/tests/service.rs` provider/model metadata discovery; provider-specific catalog policy unconfirmed. |
| `packages/provider-opencode/src/server/status.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-opencode/src/server/textGeneration.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/toolItems.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/usage.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/v2/OpenCode2Client.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/v2/OpenCode2Server.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/v2/OpenCode2Service.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-opencode/src/server/versionProbe.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-pi/src/server/adapter.test.ts` | `hoh-harness-pi/tests/pi.rs` — Native subprocess checks rejected prompts, malformed RPC recovery, aborted and errored assistant messages, ignored tool- or non-assistant failure events, and a successful subsequent turn. |
| `packages/provider-pi/src/server/commands.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-pi/src/server/driver.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-pi/src/server/mcpExtensionSource.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-pi/src/server/mcpInjection.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |
| `packages/provider-pi/src/server/status.test.ts` | Indirect — `hoh-llm/tests/{service,topology}.rs` registration, routes, disposal and provider errors; wire-specific behavior unconfirmed. |
| `packages/provider-pi/src/server/textGeneration.test.ts` | Gap — package-specific behavior not mapped to an Atelier API; inspect assertions individually. |

## SDK transport and fork integration

- `crates/hoh-protocol/tests/t3_transport.rs` adapts request correlation, cancellation and close isolation from `apps/server/src/provider/acp/AcpJsonRpcConnection.test.ts` and inbound frame handling from `packages/client-runtime/src/rpc/session.test.ts`. It also exercises fragmented input, frame size boundaries, and stdio output framing. Atelier's stdio reader skips malformed lines. ACP treats malformed responses as fatal.

| T3 test | Classification and mapping |
| --- | --- |
| `packages/effect-codex-app-server/src/client.test.ts` | Direct for duplex request/notification delivery and recovery before and after malformed messages in `hoh-sdk-jsonrpc-server/tests/t3_transport_lifecycle.rs`. |

## Atelier desktop regressions

- `apps/hoh-desktop/src/external_ui/installation_tests.rs` exercises installing packaged UI-only plugins outside any checkout, parallel install outcomes, profile isolation, reviewed package identity, download retry and contract validation.
- `ui/tests/e2e-t3/clipboard.py` exercises GTK clipboard owners in the packaged Linux window. The same composer pastes images and text with US and Russian keyboard layouts, then confirms exact copied text and no restored image.

## Window-host settings wire

- `ui/tests/hoh-host/t3-settings-wire.test.mjs` adapts preference and migration cases from `packages/shared/src/serverSettings.test.ts` through the real local host settings API.
