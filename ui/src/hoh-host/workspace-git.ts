import type {
  GitRunStackedActionInput, GitRunStackedActionResult, VcsListRefsInput, VcsPullInput, VcsStatusResult, VcsSwitchRefInput,
} from '../t3/base/contracts/git.ts';
import type {
  ReviewBranchCommitsInput, ReviewDiffFileContentsInput, ReviewDiffPreviewInput,
} from '../t3/base/contracts/review.ts';
import { englishError } from './errors.ts';
import { RpcFailure, type StreamSink } from './wire.ts';

export type WorkspaceGitQuery =
  | { action: 'status' }
  | { action: 'repositoryRemotes'; identity?: { repositoryId: string; checkoutId: string } }
  | ({ action: 'listRefs' } & Omit<VcsListRefsInput, 'cwd'>)
  | ({ action: 'diffPreview' } & Omit<ReviewDiffPreviewInput, 'cwd'>)
  | ({ action: 'branchCommits' } & Omit<ReviewBranchCommitsInput, 'cwd'>)
  | ({ action: 'diffFileContents' } & Omit<ReviewDiffFileContentsInput, 'cwd'>);

export type WorkspaceGitMutation =
  | { type: 'commit'; message: string; filePaths?: readonly string[] }
  | { type: 'switchRef'; refName: string }
  | { type: 'pull' }
  | { type: 'push' };

export type GitOwner = Pick<GitRunStackedActionInput, 'threadId' | 'projectId'>;
const NO_REPO: VcsStatusResult = {
  isRepo: false, hasPrimaryRemote: false, isDefaultRef: false, refName: null,
  hasWorkingTreeChanges: false, workingTree: { files: [], insertions: 0, deletions: 0 },
  hasUpstream: false, aheadCount: 0, behindCount: 0, pr: null,
};

const STATUS_POLL_MS = 5000;
const toGitFailure = (cwd: string, operation: string, error: unknown) => {
  const reason = error && typeof error === 'object' && 'reason' in error && typeof error.reason === 'string'
    ? error.reason : undefined;
  return new RpcFailure({
    _tag: 'GitCommandError', operation, command: 'git', cwd,
    detail: englishError(error, 'The Git action could not finish.'),
    ...(reason ? { reason } : {}),
  });
};

function snapshot({
  hasUpstream, aheadCount, behindCount, aheadOfDefaultCount, pr, ...local
}: VcsStatusResult) {
  return {
    _tag: 'snapshot', local,
    remote: local.isRepo ? { hasUpstream, aheadCount, behindCount, aheadOfDefaultCount, pr } : null,
  };
}

interface StatusObserver {
  sink: StreamSink;
  branchOnly: boolean;
  last?: string;
}
interface StatusPoll {
  observers: Set<StatusObserver>;
  timer?: ReturnType<typeof setTimeout>;
}

// Both of T3's checkout subscriptions share the same native status read. Recheck
// while observed so an edit made outside HoH also reaches the Changes panel.
export class WorkspaceGit {
  private readonly pending = new Map<string, Promise<VcsStatusResult>>();
  private readonly polls = new Map<string, StatusPoll>();
  private readonly writing = new Map<string, WorkspaceGitMutation['type'] | 'removeWorktree'>();

  constructor(
    private readonly query: (cwd: string, query: WorkspaceGitQuery) => Promise<unknown>,
    private readonly write?: (cwd: string, mutation: WorkspaceGitMutation, owner?: GitOwner) => Promise<unknown>,
  ) {}

  private status(cwd: string): Promise<VcsStatusResult> {
    const existing = this.pending.get(cwd);
    if (existing) return existing;
    const reading = this.query(cwd, { action: 'status' }).then(
      result => (result as VcsStatusResult | null) ?? NO_REPO,
      error => { throw toGitFailure(cwd, 'status', error); },
    ).finally(() => this.pending.delete(cwd));
    this.pending.set(cwd, reading);
    return reading;
  }

  private notify(cwd: string, status: VcsStatusResult) {
    for (const observer of this.polls.get(cwd)?.observers ?? []) {
      const value = observer.branchOnly ? { refName: status.refName, isRepo: status.isRepo } : snapshot(status);
      const key = JSON.stringify(value);
      if (observer.last !== key) {
        observer.last = key;
        observer.sink.emit(value);
      }
    }
  }

  async refresh(input: { cwd: string }) {
    const status = await this.status(input.cwd);
    this.notify(input.cwd, status);
    return status;
  }

  subscribe(input: { cwd: string }, sink: StreamSink, branchOnly = false): () => void {
    const cwd = input.cwd;
    let poll = this.polls.get(cwd);
    if (!poll) {
      poll = { observers: new Set() };
      this.polls.set(cwd, poll);
    }
    const current = poll;
    const observer: StatusObserver = { sink, branchOnly };
    const first = !poll.observers.size;
    poll.observers.add(observer);
    const stop = () => {
      current.observers.delete(observer);
      if (!current.observers.size && this.polls.get(cwd) === current) {
        if (current.timer !== undefined) clearTimeout(current.timer);
        this.polls.delete(cwd);
      }
    };
    const read = async () => {
      try {
        await this.refresh(input);
      } catch (error) {
        // A later poll can fail after earlier snapshots were delivered. End every
        // observer with the failure so the UI cannot keep presenting that snapshot
        // as current. A fresh subscription is the explicit retry.
        if (this.polls.get(cwd) === current) {
          for (const active of [...current.observers]) {
            current.observers.delete(active);
            active.sink.fail(error);
          }
          if (current.timer !== undefined) clearTimeout(current.timer);
          this.polls.delete(cwd);
        }
      }
    };
    if (first) {
      const tick = async () => {
        await read();
        if (this.polls.get(cwd) === current) current.timer = setTimeout(tick, STATUS_POLL_MS);
      };
      void tick();
    } else {
      void read();
    }
    return stop;
  }

  stop(): void {
    for (const poll of this.polls.values()) {
      if (poll.timer !== undefined) clearTimeout(poll.timer);
      poll.observers.clear();
    }
    this.polls.clear();
  }

  async listRefs({ cwd, ...input }: VcsListRefsInput) {
    return this.run(cwd, { action: 'listRefs', ...input }, {
      isRepo: false, hasPrimaryRemote: false, refs: [], nextCursor: null, totalCount: 0,
    });
  }

  async diffPreview({ cwd, ...input }: ReviewDiffPreviewInput) {
    const result = await this.run(cwd, { action: 'diffPreview', ...input }, { cwd, sources: [] });
    return { ...result, generatedAt: new Date().toISOString() };
  }

  branchCommits({ cwd, ...input }: ReviewBranchCommitsInput) {
    return this.run(cwd, { action: 'branchCommits', ...input }, { commits: [], truncated: false });
  }

  async fileContents({ cwd, ...input }: ReviewDiffFileContentsInput) {
    const result = await this.run(cwd, { action: 'diffFileContents', ...input }, null);
    if (result === null) throw toGitFailure(cwd, 'diffFileContents', 'The project folder is not a Git checkout.');
    return result;
  }

  switchRef({ cwd, refName, threadId }: VcsSwitchRefInput) {
    return this.apply(cwd, { type: 'switchRef', refName }, threadId ? { threadId } : undefined);
  }

  pull({ cwd, threadId }: VcsPullInput) {
    return this.apply(cwd, { type: 'pull' }, threadId ? { threadId } : undefined);
  }

  runAction(input: GitRunStackedActionInput, sink: StreamSink) {
    const { cwd, actionId, action } = input;
    if ((action !== 'commit' && action !== 'push') || input.featureBranch) {
      sink.fail(toGitFailure(cwd, action, 'Choose Commit or Push for this checkout.'));
      return;
    }
    const base = { cwd, actionId, action };
    sink.emit({ ...base, kind: 'action_started', phases: [action] });
    sink.emit({ ...base, kind: 'phase_started', phase: action, label: action === 'commit' ? 'Committing' : 'Pushing' });
    const mutation: WorkspaceGitMutation = action === 'commit'
      ? { type: 'commit', message: input.commitMessage ?? '', ...(input.filePaths ? { filePaths: input.filePaths } : {}) }
      : { type: 'push' };
    void this.apply(cwd, mutation, input).then(output => {
      const commit = output as GitRunStackedActionResult['commit'];
      const { trackingWarning, ...push } = output as GitRunStackedActionResult['push'] & { trackingWarning?: boolean };
      const skipped = { status: 'skipped_not_requested' as const };
      const result: GitRunStackedActionResult = {
        action, branch: skipped, pr: skipped,
        commit: action === 'commit' ? commit : skipped,
        push: action === 'push' ? push : skipped,
        toast: {
          title: action === 'commit'
            ? commit.status === 'created' ? 'Committed' : 'No changes to commit'
            : push.status === 'pushed' ? 'Pushed' : 'Already up to date',
          ...(trackingWarning ? { description: 'Git could not save remote tracking in this checkout.' } : {}),
          cta: { kind: 'none' },
        },
      };
      sink.emit({ ...base, kind: 'action_finished', result });
      sink.end();
    }, error => sink.fail(error));
  }

  private async apply(cwd: string, mutation: WorkspaceGitMutation, owner?: GitOwner) {
    const write = this.write;
    if (!write) throw toGitFailure(cwd, mutation.type, 'Git actions are unavailable in this window.');
    return this.runMutation(cwd, mutation.type, () => write(cwd, mutation, owner));
  }

  isRemoving(cwd: string) {
    return this.writing.get(cwd) === 'removeWorktree';
  }

  async runMutation<T>(cwd: string, operation: WorkspaceGitMutation['type'] | 'removeWorktree', run: () => Promise<T>) {
    if (this.writing.has(cwd)) throw toGitFailure(cwd, operation, 'Another Git action is running in this checkout.');
    this.writing.set(cwd, operation);
    try {
      return await run();
    } catch (error) {
      throw toGitFailure(cwd, operation, error);
    } finally {
      this.writing.delete(cwd);
      // An in-flight status may still reflect the checkout before the action.
      void Promise.resolve(this.pending.get(cwd)).catch(() => undefined)
        .then(() => this.refresh({ cwd })).catch(() => undefined);
    }
  }

  private async run<T>(cwd: string, query: WorkspaceGitQuery, fallback: T): Promise<T> {
    try {
      return (await this.query(cwd, query) as T | null) ?? fallback;
    } catch (error) {
      throw toGitFailure(cwd, query.action, error);
    }
  }
}
