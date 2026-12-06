import { createHash } from 'node:crypto';
// A scriptable HoH engine for the host's tests: the methods and notifications of the real one
// (ui/src/screens/chat/transport.ts), with per-session history that survives a "restart"
// (a new FakeEngine over the same `store`). Tests drive the turn themselves: `emitEvent`,
// `emitFrame`, `askApproval`, `askQuestion`.
export const HOME = '/home/person';
export const DEFAULT_FOLDER = '/home/person/Documents/HoH';
const FOLDERS = [HOME, '/home/person/Documents', DEFAULT_FOLDER, '/home/person/Projects', '/home/person/Projects/site', '/home/person/Projects/tools', '/home/person/.config'];

export class FakeEngine {
  constructor({ store = new Map(), discovery, codexDiscovery, piDiscovery, kimiDiscovery, agentSessionProjects = [], access = { mode: 'confirm', selected: { executor: 'claude', model: 'claude-sonnet' } }, folders = FOLDERS } = {}) {
    /** Folders on the fake disk; `refuseFolder` makes the person press «Отклонить» in the protection window. */
    this.folders = new Set(folders); this.refuseFolder = false;
    /** Folders added as projects (`hoh/workspace/add`). */
    this.projectFolders = new Set();
    this.agentSessionProjects = agentSessionProjects;
    this.store = store; // sessionId -> { title, events: [], updatedAt }
    this.listeners = new Set(); this.questionListeners = new Set(); this.statusListeners = new Set();
    this.requests = []; this.decisions = []; this.answers = []; this.starts = []; this.counter = 0; this.clock = 1_700_000_000_000;
    this.open = new Set();
    this.discovery = discovery ?? { executor: 'claude', installed: true, version: '2.1.0', versionStatus: 'supported', auth: 'authenticated',
      models: [{ id: 'claude-sonnet', displayName: 'Claude Sonnet', isDefault: true }, { id: 'claude-opus', displayName: 'Claude Opus' }], detail: null };
    this.codexDiscovery = codexDiscovery ?? { executor: 'codex', installed: true, version: '0.166.0', versionStatus: 'supported', auth: 'authenticated',
      models: [{ id: 'gpt-6-sol', displayName: 'GPT-6 Sol', isDefault: true, defaultEffort: 'medium', effortLevels: [{ id: 'low' }, { id: 'medium' }, { id: 'high' }] }], detail: null };
    this.piDiscovery = piDiscovery ?? { executor: 'pi', installed: false, version: null, versionStatus: 'unknown', auth: 'unknown', models: [], detail: 'Pi CLI (pi) was not found on PATH.' };
    this.kimiDiscovery = kimiDiscovery ?? { executor: 'kimi', installed: false, version: null, versionStatus: 'unknown', auth: 'unknown', models: [], detail: 'Kimi Code CLI was not found.' };
    this.access = access;
    this.sessionAccess = new Map();
  }
  tick() { return this.clock += 1000; }
  seed(id, title, events) {
    const session = { title, events: [], updatedAt: this.tick(), executor: this.access.selected.executor };
    this.store.set(id, session);
    for (const [type, data] of events) this.persist(id, type, data);
    return session;
  }
  persist(sessionId, type, data) {
    const session = this.store.get(sessionId);
    const event = { seq: session.events.length, time: this.tick(), type, data };
    session.events.push(event); session.updatedAt = event.time;
    return event;
  }
  /** A durable event, as the engine stores it and announces it. */
  emitEvent(sessionId, type, data) {
    const event = this.persist(sessionId, type, data);
    this.notify('session.event', { sessionId, event });
    return event;
  }
  emitFrame(sessionId, frame) { this.notify('session.assistant-stream', { sessionId, frame }); }
  emitStatus(sessionId, status) {
    const session = this.store.get(sessionId);
    if (session) session.runningRuntimeMode = status === 'running' ? (this.sessionAccess.get(sessionId) ?? session.runtimeMode ?? 'confirm') : null;
    this.notify('session.status', { sessionId, status });
  }
  askApproval(sessionId, approvalId, humanText) { this.notify('approval.pending', { approvalId, sessionId, risk: 'unassessed', humanText, expiresAt: this.clock + 60_000 }); }
  askQuestion(question) { for (const listener of this.questionListeners) listener(question); }
  notify(method, params) { for (const listener of this.listeners) listener({ method, params }); }
  async subscribe(listener) { this.listeners.add(listener); return () => this.listeners.delete(listener); }
  async subscribeQuestions(listener) { this.questionListeners.add(listener); return () => this.questionListeners.delete(listener); }
  async subscribeStatus(listener) { this.statusListeners.add(listener); return () => this.statusListeners.delete(listener); }
  async scanAgentSessionProjects() {
    this.requests.push({ method: 'scan_agent_session_projects', params: {} });
    return { candidates: this.agentSessionProjects, truncated: false };
  }
  setStatus(state) { for (const listener of this.statusListeners) listener({ state }); }
  async answerQuestion(requestId, answer) { this.answers.push({ requestId, answer }); }
  async decideApproval(approvalId, outcome) {
    this.decisions.push({ approvalId, outcome });
  }
  /** The Tauri host's `browse_folders`, as T3's server browses (apps/server WorkspaceEntries.browse). */
  async browseFolders({ partialPath, cwd }) {
    this.requests.push({ method: 'browse_folders', params: { partialPath, cwd } });
    const path = partialPath === '~' ? HOME : partialPath.startsWith('~/') ? HOME + partialPath.slice(1) : partialPath.startsWith('/') ? partialPath : (cwd ?? '') + '/' + partialPath;
    const ends = partialPath.endsWith('/') || partialPath === '~';
    const parent = ends ? path.replace(/\/+$/, '') || '/' : path.slice(0, path.lastIndexOf('/')) || '/';
    const prefix = ends ? '' : path.slice(path.lastIndexOf('/') + 1);
    if (!this.folders.has(parent)) throw new Error(`No such folder: ${parent}`);
    const entries = [...this.folders].filter(folder => folder.startsWith(parent === '/' ? '/' : parent + '/') && !folder.slice(parent.length + 1).includes('/'))
      .map(folder => ({ name: folder.slice(folder.lastIndexOf('/') + 1), fullPath: folder }))
      .filter(entry => entry.name.toLowerCase().startsWith(prefix.toLowerCase()) && (ends || prefix.startsWith('.') || !entry.name.startsWith('.')))
      .sort((a, b) => a.name.localeCompare(b.name));
    return { parentPath: parent, entries };
  }
  async request(method, params) {
    this.requests ??= [];
    this.requests.push({ method, params: structuredClone(params) });
    switch (method) {
      case 'hoh/executor/discover': return ({ pi: this.piDiscovery, kimi: this.kimiDiscovery, codex: this.codexDiscovery })[params.executor] ?? this.discovery;
      case 'hoh/executor/access/get': {
        const answer = { executor: params.executor, mode: this.access.mode, runtimeMode: this.access.mode, effective: { mode: this.access.mode, flags: [] }, selected: this.access.selected };
        const session = params.sessionId ? this.store.get(params.sessionId) : undefined;
        const chosen = params.sessionId ? (this.sessionAccess.get(params.sessionId) ?? session?.runtimeMode) : undefined;
        const running = session?.runningRuntimeMode;
        return session?.executor || session?.model ? { ...answer, session: {
          executor: session.executor ?? 'claude', model: session.model, privacy: 'remote',
          mode: (chosen ?? this.access.mode) === 'full' ? 'full' : 'confirm', runtimeMode: chosen ?? this.access.mode,
          running: running == null ? null : running === 'full' ? 'full' : 'confirm',
          runningRuntimeMode: running ?? null, pending: running != null && running !== chosen,
        } } : answer;
      }
      case 'hoh/executor/access/set':
        if (params.sessionId) {
          const chosen = params.runtimeMode ?? params.mode;
          this.sessionAccess.set(params.sessionId, chosen);
          if (this.store.has(params.sessionId)) this.store.get(params.sessionId).runtimeMode = chosen;
        }
        else this.access = { ...this.access, mode: params.runtimeMode ?? params.mode };
        return {};
      case 'hoh/executor/select': this.access = { ...this.access, selected: { executor: params.executor, model: params.model } }; return {};
      case 'hoh/executor/title/cancel':
        (this.cancelledTitleIds ??= new Set()).add(params.cancellationId);
        return { cancelled: true };
      case 'session/list': return { sessions: [...this.store.entries()].filter(([id]) => !params.sessionId || id === params.sessionId).map(([id, s]) => ({
        id, title: s.title, employeeId: 'employee-1', updatedAt: s.updatedAt, chatTitleRead: true,
        ...(s.sideChat ? { sideChat: s.sideChat } : {}),
        ...(s.forkOrigin ? { forkOrigin: s.forkOrigin } : {}),
        ...(s.delegation ? { delegation: s.delegation } : {}),
        ...(s.chatTitle ? { chatTitle: s.chatTitle, chatTitleSeq: s.chatTitleSeq } : {}),
      })) };
      case 'session/chat-title/set': {
        const session = this.store.get(params.sessionId);
        const live = this.open.has(params.sessionId);
        if (!session || (!live && params.chatTitle.kind !== 'manual')) throw new Error('unknown SDK session');
        if (params.cancellationId && [...(this.cancelledTitleIds ?? [])].some(scope =>
          params.cancellationId === scope || params.cancellationId.startsWith(scope + '/'))) {
          throw new Error('The title request was cancelled.');
        }
        const previous = session.chatTitle;
        const next = params.chatTitle;
        if (previous?.kind === next.kind && previous.title === next.title) return { applied: true, chatTitle: previous, seq: session.chatTitleSeq };
        if (previous && next.kind === 'manual' && params.cancellationId !== undefined && params.expectedSeq !== session.chatTitleSeq) {
          return { applied: false, chatTitle: previous, seq: session.chatTitleSeq };
        }
        if (previous && next.kind !== 'manual' && (previous.kind !== 'pending' || next.kind === 'pending')) {
          return { applied: false, chatTitle: previous, seq: session.chatTitleSeq };
        }
        session.chatTitle = next;
        const event = this.persist(params.sessionId, 'plugin:hoh-window/chat-title', { ...next, sessionId: params.sessionId });
        session.chatTitleSeq = event.seq;
        if (live) this.notify('session.event', { sessionId: params.sessionId, event });
        return { applied: true, chatTitle: next, seq: event.seq };
      }
      case 'session/resume': if (!this.store.has(params.sessionId)) throw new Error('session not found'); this.open.add(params.sessionId); return {};
      case 'session/wait': return {};
      case 'session/working-directory/get':
        if (!this.store.has(params.sessionId)) this.store.set(params.sessionId, {
          title: '', events: [], updatedAt: this.tick(),
          executor: this.access.selected.executor, model: this.access.selected.model,
        });
        this.open.add(params.sessionId);
        return { cwd: this.store.get(params.sessionId).cwd ?? DEFAULT_FOLDER };
      // As the Tauri host and the engine answer it: the person allows the folder, the engine records it.
      case 'session/working-directory/set': {
        if (this.refuseFolder) throw { code: 'rejected', message: 'Действие отклонено' };
        if (!this.store.has(params.sessionId)) this.store.set(params.sessionId, { title: '', events: [], updatedAt: this.tick() });
        // The engine's file system resolves `~` (crates/hoh-fs-local) and answers the folder it set.
        const path = params.path === '~' || params.path.startsWith('~/') ? HOME + params.path.slice(1) : params.path;
        if (!this.folders.has(path)) throw { code: 'refused', message: 'Помощник отклонил запрос' };
        this.store.get(params.sessionId).cwd = path;
        this.emitEvent(params.sessionId, 'working-directory/change', { cwd: path });
        return { cwd: path };
      }
      case 'session/events': {
        const session = this.store.get(params.sessionId); if (!session) throw new Error('unknown SDK session');
        const after = params.afterSeq ?? -1;
        const events = params.tail === true
          ? session.events.slice(-params.limit)
          : session.events.filter(e => e.seq > after).slice(0, params.limit);
        return { events, nextSeq: events.at(-1)?.seq ?? after };
      }
      case 'session/fork-side-chat': {
        const source = this.store.get(params.sessionId);
        const completed = source.events.findLastIndex(event => event.type === 'turn/end');
        const active = source.events.findIndex((event, index) => index > completed && event.type === 'turn/start');
        const prompt = active < 0 || !params.includeActivePrompt ? -1 : source.events.findIndex((event, index) => index > active
          && event.type === 'user/message' && event.data.source?.kind === 'user');
        const boundary = prompt >= 0 ? prompt : Math.max(completed, active - 1);
        const seed = source.events.slice(0, boundary + 1).map(({ type, data }) => [type, data]);
        const child = this.seed(params.targetSessionId, 'Side chat', [...seed, ['session/end-seed', { inherited: true }]]);
        const sideChat = { parentSessionId: params.sessionId, seedEndSeq: seed.length };
        Object.assign(child, { executor: source.executor, model: source.model ?? 'claude-sonnet', cwd: source.cwd, sideChat });
        this.open.add(params.targetSessionId);
        return { sessionId: params.targetSessionId, seedEndSeq: seed.length };
      }
      case 'session/fork-at-turn': {
        const source = this.store.get(params.sessionId);
        const existing = this.store.get(params.targetSessionId);
        if (existing?.forkOrigin?.parentSessionId === params.sessionId && existing.forkOrigin.sourceTurnEndSeq === params.turnEndSeq) {
          return { sessionId: params.targetSessionId, seedEndSeq: params.turnEndSeq + 1 };
        }
        const end = source?.events.findIndex(event => event.seq === params.turnEndSeq
          && event.type === 'turn/end' && event.data.reason?.kind === 'completed');
        if (!(end >= 0) || existing || source.sideChat) throw new Error('The selected completed turn is unavailable.');
        const seed = source.events.slice(0, end + 1).map(({ type, data }) => [
          type, type === 'plugin:external-harness/session' ? { ...data, nativeSessionId: null } : data,
        ]);
        const origin = { parentSessionId: params.sessionId, rootSessionId: source.forkOrigin?.rootSessionId ?? params.sessionId, sourceTurnEndSeq: params.turnEndSeq };
        const child = this.seed(params.targetSessionId, 'Fork', [...seed,
          ['session/end-seed', { inherited: true }],
          ['plugin:hoh-window/fork-origin', { sessionId: params.targetSessionId, origin }],
        ]);
        Object.assign(child, { executor: source.executor, model: source.model ?? 'claude-sonnet', cwd: source.cwd, forkOrigin: origin });
        child.chatTitle = { kind: 'manual', title: params.title };
        child.chatTitleSeq = this.persist(params.targetSessionId, 'plugin:hoh-window/chat-title', {
          sessionId: params.targetSessionId, ...child.chatTitle,
        }).seq;
        this.open.add(params.targetSessionId);
        return { sessionId: params.targetSessionId, seedEndSeq: seed.length };
      }
      case 'session/delegate-task': {
        const source = this.store.get(params.sessionId);
        const existing = this.store.get(params.targetSessionId);
        if (existing) {
          if (JSON.stringify(existing.delegationRequest) !== JSON.stringify(params)) throw new Error('This delegation ID belongs to another request.');
          return { sessionId: params.targetSessionId };
        }
        if (!source || (source.cwd ?? DEFAULT_FOLDER) !== params.cwd
          || source.events[params.parentMessageSeq]?.type !== 'user/message') throw new Error('Invalid parent conversation.');
        const delegation = { parentSessionId: params.sessionId, rootSessionId: source.delegation?.rootSessionId ?? params.sessionId };
        const child = this.seed(params.targetSessionId, params.title, [
          ['working-directory/change', { cwd: params.cwd }],
          ['plugin:hoh-window/delegated-task', {
            sessionId: params.targetSessionId, rootSessionId: delegation.rootSessionId, request: params,
          }],
        ]);
        Object.assign(child, { executor: params.executor, model: params.model, cwd: params.cwd, delegation, delegationRequest: params });
        child.chatTitle = { kind: 'manual', title: params.title };
        child.chatTitleSeq = this.persist(params.targetSessionId, 'plugin:hoh-window/chat-title', {
          sessionId: params.targetSessionId, ...child.chatTitle,
        }).seq;
        this.open.add(params.targetSessionId);
        return { sessionId: params.targetSessionId };
      }
      case 'session/merge-back': {
        const source = this.store.get(params.sourceSessionId);
        const target = this.store.get(params.sessionId);
        const prior = target.events.find(event => event.type === 'plugin:hoh-window/merge-back'
          && event.data.commandId === params.commandId);
        if (prior) return {};
        const mergeBack = { ...params, sourceTitle: source.title };
        target.pendingMergeBack = mergeBack;
        this.emitEvent(params.sessionId, 'plugin:hoh-window/merge-back', mergeBack);
        return {};
      }
      case 'session/fork-for-edit': {
        const source = this.store.get(params.sessionId);
        const index = source.events.findIndex(event => event.type === 'user/message' && event.data.id === params.messageId);
        const start = source.events.slice(0, index).findLastIndex(event => event.type === 'turn/start');
        if (index < 0 || start < 0) throw new Error('This message is no longer available to edit.');
        const seed = source.events.slice(0, start).map(({ type, data }) => [type, data]);
        this.seed(params.targetSessionId, '', [...seed, ['session/end-seed', { inherited: true }]]);
        Object.assign(this.store.get(params.targetSessionId), { executor: source.executor, model: source.model, cwd: source.cwd });
        if (source.executor === 'kimi') {
          this.persist(params.targetSessionId, 'plugin:external-harness/session', { harness: 'kimi', model: source.model });
        }
        this.open.add(params.targetSessionId);
        return { sessionId: params.targetSessionId, attachments: source.events[index].data.content.filter(block => block.type === 'image' || block.type === 'file') };
      }
      case 'session/attachment/read': {
        const { attachment, offset } = params;
        const data = (this.fileAttachments ??= new Map()).get(attachment.attachmentId);
        if (!data || offset < 0 || offset >= data.length) throw new Error('Invalid attachment range');
        return { data: data.subarray(offset, offset + 1024 * 1024).toString('base64') };
      }
      case 'session/prompt': {
        if (!this.store.has(params.sessionId)) throw new Error('unknown SDK session');
        const session = this.store.get(params.sessionId);
        session.promptReceipts ??= new Map();
        const content = JSON.stringify([params.contentBlocks, params.promptPresentation, params.freshContext === true]);
        if (typeof params.messageId === 'string') {
          const prior = session.promptReceipts.get(params.messageId);
          if (prior !== undefined) {
            if (prior !== content) throw new Error('This message ID was already accepted with different content.');
            return { messageId: params.messageId };
          }
          session.promptReceipts.set(params.messageId, content);
        }
        session.executor ??= this.access.selected.executor;
        session.model ??= this.access.selected.model;
        session.runningRuntimeMode = params.interactionMode === 'plan' ? 'plan' : session.runtimeMode ?? 'confirm';
        this.starts.push({ sessionId: params.sessionId, executor: session.executor, cwd: session.cwd ?? DEFAULT_FOLDER });
        const text = params.contentBlocks.map(block => block.text ?? '').join('');
        const files = params.contentBlocks.filter(block => block.type === 'file').map(block => {
          if (block.attachment) return block;
          const bytes = Buffer.from(block.data, 'base64');
          const attachmentId = 'sha256:' + createHash('sha256').update(bytes).digest('hex');
          (this.fileAttachments ??= new Map()).set(attachmentId, bytes);
          return {
            type: 'file', attachment: { attachmentId, name: block.name, bytes: bytes.length },
            display: block.display,
          };
        });
        const messageId = params.messageId ?? `engine-m-${++this.counter}`;
        // After answering, the engine starts the turn and then records its message (session.v4 order).
        setTimeout(() => {
          const mergeBack = session.pendingMergeBack;
          session.pendingMergeBack = undefined;
          this.emitEvent(params.sessionId, 'plugin:external-harness/launch', { runtimeMode: session.runningRuntimeMode, interactionMode: params.interactionMode === 'plan' ? 'plan' : 'default' });
          this.emitEvent(params.sessionId, 'turn/start', { turn: 1 });
          this.emitEvent(params.sessionId, 'step/start', { turn: 1, step: 1 });
          this.emitEvent(params.sessionId, 'user/message', {
            id: messageId,
            source: { kind: 'user', ...(params.promptPresentation ? { promptPresentation: params.promptPresentation } : {}),
              ...(mergeBack ? { mergeBack } : {}), ...(params.freshContext === true ? { freshContext: true } : {}) },
            content: [...files, { type: 'text', text }],
          });
          if (session.executor === 'kimi' && params.executorModel && session.model !== params.executorModel) {
            session.model = params.executorModel;
            this.emitEvent(params.sessionId, 'plugin:external-harness/session', { harness: 'kimi', model: session.model });
          }
        }, 0);
        return { messageId };
      }
      case 'session/delete': this.store.delete(params.sessionId); return {};
      case 'session/cancel': this.cancelled = (this.cancelled ?? 0) + 1; return {};
      case 'session/force-stop': {
        const prompt = this.store.get(params.sessionId)?.events.findLast(event =>
          event.type === 'user/message' && event.data.source?.kind === 'user');
        return { outcome: prompt?.data.id === params.messageId ? 'released' : 'superseded' };
      }
      // HOH-41: the person's "Add project" (confirmed by that action in the main window): the engine resolves `~`
      // and keeps the folder as a project folder.
      case 'hoh/workspace/add': {
        if (this.refuseFolder) throw { code: 'rejected', message: 'Действие отклонено' };
        const path = params.cwd === '~' || params.cwd.startsWith('~/') ? HOME + params.cwd.slice(1) : params.cwd;
        if (!this.folders.has(path)) throw new Error(`the folder "${params.cwd}" cannot be opened: No such file or directory`);
        this.projectFolders.add(path);
        return { cwd: path };
      }
      // HOH-41: as the engine answers them, only for a folder it knows (its default one, a project's or a conversation's).
      case 'hoh/workspace/entries': case 'hoh/executor/commands': {
        const known = new Set([DEFAULT_FOLDER, ...this.projectFolders, ...[...this.store.values()].map(session => session.cwd).filter(Boolean)]);
        // `defaultIsData`: the engine runs in its own data folder (the desktop) and names no default folder.
        if (params.cwd === undefined && this.defaultIsData) throw new Error('"/home/person/.local/share/hoh/engine" holds the data of HoH');
        const cwd = params.cwd ?? DEFAULT_FOLDER;
        if (!known.has(cwd)) throw new Error(`"${cwd}" is not a folder this engine knows`);
        if (method === 'hoh/executor/commands') {
          if (this.commandsFail) throw new Error('Claude Code is not installed');
          const catalog = this.commandCatalogs?.[params.executor];
          return { executor: params.executor, cwd, commands: catalog?.commands ?? this.commands ?? [], skills: catalog?.skills ?? this.skills ?? [] };
        }
        const entries = (this.files ?? []).filter(entry => entry.path.includes(params.query));
        return { entries: entries.slice(0, params.limit), truncated: entries.length > params.limit };
      }
      default: throw new Error('method-unavailable');
    }
  }
}
