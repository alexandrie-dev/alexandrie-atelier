import {
  DEFAULT_MAX_TERMINAL_BUFFER_BYTES, DEFAULT_TERMINAL_ID, retainedTerminalHistory,
  TerminalAttachInput, TerminalClearInput, TerminalCloseInput, TerminalObserveInput,
  TerminalOpenInput, TerminalResizeInput, TerminalWriteInput,
  type TerminalSessionInput, type TerminalSessionSnapshot, type TerminalSummary,
} from '@t3tools/contracts';
import * as Schema from 'effect/Schema';
import type { WindowTerminalParams, WindowTerminalRequest, WindowTerminalResult } from '../protocol.ts';
import { base64Of, bytesOfBase64 } from './composer.ts';
import { englishError } from './errors.ts';
import { RpcFailure, type Handlers, type StreamSink } from './wire.ts';

type TerminalFolder = { cwd: string; worktreePath: string | null };
type TerminalSlot = {
  lease: string | null;
  launchPath: string;
  snapshot: TerminalSessionSnapshot;
  offset: number;
  decoder: TextDecoder;
  sinks: Set<StreamSink>;
  timer?: ReturnType<typeof setTimeout>;
  reading: boolean;
};

const addressOf = ({ threadId, terminalId }: TerminalSessionInput) => JSON.stringify([threadId, terminalId]);
const lookupError = ({ threadId, terminalId }: TerminalSessionInput) =>
  new RpcFailure({ _tag: 'TerminalSessionLookupError', threadId, terminalId });
const causeOf = (error: unknown) => ({ name: 'Error', message: englishError(error) });

export class WorkspaceTerminals {
  private readonly slots = new Map<string, TerminalSlot>();
  private readonly openings = new Map<string, { input: TerminalOpenInput; promise: Promise<TerminalSlot> }>();
  private readonly metadata = new Set<StreamSink>();
  private readonly managerId = globalThis.crypto?.randomUUID?.() ?? `atelier-terminal-${Math.random()}`;
  private generation = 0;

  constructor(
    private readonly request: (params: WindowTerminalParams) => Promise<WindowTerminalResult>,
    private readonly folderFor: (input: TerminalOpenInput) => Promise<TerminalFolder>,
    private readonly now: () => number,
  ) {}

  private rpc(input: TerminalSessionInput, request: WindowTerminalRequest) {
    return this.request({ sessionId: input.threadId, terminalId: input.terminalId, request });
  }

  private get(input: TerminalSessionInput) {
    const slot = this.slots.get(addressOf(input));
    if (!slot) throw lookupError(input);
    return slot;
  }

  private summary({ snapshot: { history, sequence, cols, rows, error, ...summary } }: TerminalSlot): TerminalSummary {
    return { ...summary, hasRunningSubprocess: false };
  }

  private publish(slot: TerminalSlot) {
    const event = { type: 'upsert', terminal: this.summary(slot) };
    for (const sink of this.metadata) sink.emit(event);
  }

  private event(slot: TerminalSlot, event: Record<string, unknown>) {
    const { threadId, terminalId, sequence = 0 } = slot.snapshot;
    slot.snapshot = { ...slot.snapshot, sequence: sequence + 1, updatedAt: new Date(this.now()).toISOString() };
    for (const sink of slot.sinks) sink.emit({ threadId, terminalId, sequence: sequence + 1, ...event });
  }

  private async open(input: TerminalOpenInput) {
    const key = addressOf(input);
    const generation = this.generation;
    const displayed = input.worktreePath ?? input.cwd;
    try {
      const pending = this.openings.get(key);
      if (pending) {
        if ((pending.input.worktreePath ?? pending.input.cwd) !== displayed) throw new Error('The terminal is opening in another checkout.');
        return await pending.promise;
      }
      const current = (): boolean => generation === this.generation && this.openings.get(key)?.promise === opening;
      const opening: Promise<TerminalSlot> = Promise.resolve().then(async () => {
        const { cwd, worktreePath } = await this.folderFor(input);
        if (!current()) throw new Error('The chat is unavailable.');
        const existing = this.slots.get(key);
        if (existing?.snapshot.cwd === cwd && existing.snapshot.worktreePath === worktreePath) return existing;
        if (existing) throw new Error('Close the terminal from the previous checkout before opening another.');
        const cols = input.cols ?? 80;
        const rows = input.rows ?? 24;
        const result = await this.rpc(input, { operation: 'open', cols, rows, expectedCwd: cwd });
        if (!current() || result.type !== 'opened' || result.cwd !== cwd || !result.lease) {
          throw new Error('Atelier could not confirm the terminal in this checkout.');
        }
        const label = input.terminalId === DEFAULT_TERMINAL_ID ? 'Terminal' : input.terminalId.replace(/^term-(\d+)$/, 'Terminal $1');
        const slot: TerminalSlot = {
          lease: result.lease, launchPath: displayed, offset: 0,
          decoder: new TextDecoder('utf-8', { ignoreBOM: true }),
          sinks: new Set(), reading: false,
          snapshot: {
            threadId: input.threadId, terminalId: input.terminalId, cwd, worktreePath, cols, rows,
            status: 'running', pid: null, history: '', exitCode: null, exitSignal: null, sequence: 0,
            label, updatedAt: new Date(this.now()).toISOString(),
          },
        };
        this.slots.set(key, slot);
        this.publish(slot);
        return slot;
      }).finally(() => { if (current()) this.openings.delete(key); });
      this.openings.set(key, { input, promise: opening });
      return await opening;
    } catch (error) {
      throw new RpcFailure({ _tag: 'TerminalCwdStatError', cwd: input.worktreePath ?? input.cwd, cause: causeOf(error) });
    }
  }

  private schedule(slot: TerminalSlot, delay = 50) {
    if (slot.timer !== undefined || slot.reading || !slot.lease || !slot.sinks.size || slot.snapshot.status !== 'running') return;
    slot.timer = setTimeout(() => {
      slot.timer = undefined;
      void this.read(slot);
    }, delay);
  }

  private async read(slot: TerminalSlot) {
    const lease = slot.lease;
    if (!lease || !slot.sinks.size) return;
    slot.reading = true;
    try {
      const result = await this.rpc(slot.snapshot, { operation: 'read', lease, after: slot.offset });
      if (slot.lease !== lease) return;
      if (result.type !== 'output' || result.fromByte < slot.offset || result.nextByte < result.fromByte) {
        throw new Error('The terminal returned an invalid output position.');
      }
      if (result.fromByte > slot.offset) {
        slot.decoder = new TextDecoder('utf-8', { ignoreBOM: true });
        slot.snapshot = { ...slot.snapshot, history: '' };
        this.event(slot, { type: 'cleared' });
      }
      const data = slot.decoder.decode(bytesOfBase64(result.outputBase64), { stream: !result.exit });
      slot.offset = result.nextByte;
      if (data) {
        slot.snapshot = { ...slot.snapshot, history: retainedTerminalHistory(slot.snapshot.history + data, DEFAULT_MAX_TERMINAL_BUFFER_BYTES) };
        this.event(slot, { type: 'output', data });
      }
      if (result.exit) {
        const { code, error } = result.exit;
        slot.snapshot = { ...slot.snapshot, status: error ? 'error' : 'exited', exitCode: code ?? null, ...(error ? { error } : {}) };
        this.event(slot, error ? { type: 'error', message: error } : { type: 'exited', exitCode: code ?? null, exitSignal: null });
        this.publish(slot);
      }
    } catch (error) {
      if (slot.lease !== lease) return;
      const { threadId, terminalId } = slot.snapshot;
      for (const sink of slot.sinks) sink.fail(new RpcFailure({ _tag: 'TerminalHistoryError', operation: 'read', threadId, terminalId, cause: causeOf(error) }));
      slot.sinks.clear();
    } finally {
      slot.reading = false;
      this.schedule(slot);
    }
  }

  private attach(input: TerminalAttachInput, sink: StreamSink, observe: boolean) {
    let active = true;
    let subscribed: TerminalSlot | undefined;
    void Promise.resolve().then(async () => {
      // Restore only a host-owned slot. A pending manual open may finish while the view mounts.
      const key = addressOf(input);
      const slot = this.slots.get(key)
        ?? (observe ? undefined : await this.openings.get(key)?.promise.catch(() => undefined));
      if (!active) return;
      if (!slot || this.slots.get(key) !== slot) throw lookupError(input);
      const displayed = input.worktreePath ?? input.cwd;
      const checkout = slot.snapshot.worktreePath ?? slot.snapshot.cwd;
      if (displayed !== undefined && displayed !== checkout && displayed !== slot.launchPath) {
        throw lookupError(input);
      }
      subscribed = slot;
      slot.sinks.add(sink);
      const history = input.maxHistoryBytes === undefined ? slot.snapshot.history : retainedTerminalHistory(slot.snapshot.history, input.maxHistoryBytes);
      sink.emit({ type: 'snapshot', snapshot: { ...slot.snapshot, history } });
      this.schedule(slot, 0);
    }).catch(error => { if (active) sink.fail(error); });
    return () => {
      active = false;
      if (!subscribed) return;
      subscribed.sinks.delete(sink);
      if (!subscribed.sinks.size) this.clearTimer(subscribed);
    };
  }

  private clearTimer(slot: TerminalSlot) {
    if (slot.timer !== undefined) clearTimeout(slot.timer);
    slot.timer = undefined;
  }

  private remove(slot: TerminalSlot) {
    this.clearTimer(slot);
    slot.lease = null;
    this.slots.delete(addressOf(slot.snapshot));
    this.event(slot, { type: 'closed' });
    for (const sink of slot.sinks) sink.end();
    slot.sinks.clear();
    const { threadId, terminalId } = slot.snapshot;
    for (const sink of this.metadata) sink.emit({ type: 'remove', threadId, terminalId });
  }

  private async closeOne(input: TerminalSessionInput) {
    const key = addressOf(input);
    await this.openings.get(key)?.promise.catch(() => undefined);
    const slot = this.slots.get(key);
    if (!slot) return;
    try {
      if (slot.lease) await this.rpc(input, { operation: 'close', lease: slot.lease });
    } catch (error) {
      const { threadId, terminalId } = input;
      throw new RpcFailure({ _tag: 'TerminalHistoryError', operation: 'truncate', threadId, terminalId, cause: causeOf(error) });
    }
    if (this.slots.get(key) === slot) this.remove(slot);
  }

  forgetThread(threadId: string) {
    for (const [key, { input }] of this.openings) if (input.threadId === threadId) this.openings.delete(key);
    for (const slot of this.slots.values()) if (slot.snapshot.threadId === threadId) this.remove(slot);
  }

  reset() {
    this.generation++;
    this.openings.clear();
    for (const slot of this.slots.values()) {
      this.clearTimer(slot);
      slot.lease = null;
      if (slot.snapshot.status !== 'running') continue;
      const error = 'The engine restarted. Open a new terminal to continue.';
      slot.snapshot = { ...slot.snapshot, status: 'error', error };
      this.event(slot, { type: 'error', message: error });
      this.publish(slot);
    }
  }

  stop() {
    this.reset();
    this.metadata.clear();
    this.slots.clear();
  }

  private async change(input: TerminalWriteInput | TerminalResizeInput) {
    const { threadId, terminalId } = input;
    const slot = this.get(input);
    if (!slot.lease || slot.snapshot.status !== 'running') throw new RpcFailure({ _tag: 'TerminalNotRunningError', threadId, terminalId });
    const lease = slot.lease;
    try {
      if ('data' in input) {
        if (input.binary && /[^\x00-\xff]/.test(input.data)) throw new Error('Invalid terminal input bytes.');
        const bytes = input.binary ? Uint8Array.from(input.data, char => char.charCodeAt(0)) : new TextEncoder().encode(input.data);
        await this.rpc(input, { operation: 'write', lease, inputBase64: base64Of(bytes) });
      } else {
        const { cols, rows } = input;
        await this.rpc(input, { operation: 'resize', lease, cols, rows });
        if (slot.lease === lease) {
          slot.snapshot = { ...slot.snapshot, cols, rows };
          this.event(slot, { type: 'activity', cols, rows, label: slot.snapshot.label, hasRunningSubprocess: false });
        }
      }
    } catch (error) {
      const details = { threadId, terminalId, terminalPid: 0, cause: causeOf(error) };
      throw new RpcFailure('data' in input ? { _tag: 'TerminalWriteError', ...details }
        : { _tag: 'TerminalResizeError', ...details, cols: input.cols, rows: input.rows });
    }
  }

  handlers(): Handlers {
    return {
      unary: {
        'terminal.open': async raw => (await this.open(Schema.decodeUnknownSync(TerminalOpenInput)(raw))).snapshot,
        'terminal.write': raw => this.change(Schema.decodeUnknownSync(TerminalWriteInput)(raw)),
        'terminal.resize': raw => this.change(Schema.decodeUnknownSync(TerminalResizeInput)(raw)),
        'terminal.clear': raw => {
          const slot = this.get(Schema.decodeUnknownSync(TerminalClearInput)(raw));
          slot.snapshot = { ...slot.snapshot, history: '' };
          this.event(slot, { type: 'cleared' });
        },
        'terminal.close': async raw => {
          const { threadId, terminalId } = Schema.decodeUnknownSync(TerminalCloseInput)(raw);
          if (terminalId !== undefined) return this.closeOne({ threadId, terminalId });
          const ids = new Set<string>();
          for (const { snapshot } of this.slots.values()) if (snapshot.threadId === threadId) ids.add(snapshot.terminalId);
          for (const { input } of this.openings.values()) if (input.threadId === threadId) ids.add(input.terminalId);
          for (const id of ids) await this.closeOne({ threadId, terminalId: id });
        },
      },
      stream: {
        'terminal.attach': (raw, sink) => this.attach(Schema.decodeUnknownSync(TerminalAttachInput)(raw), sink, false),
        'terminal.observe': (raw, sink) => this.attach(Schema.decodeUnknownSync(TerminalObserveInput)(raw), sink, true),
        subscribeTerminalMetadata: (_raw, sink) => {
          sink.emit({ type: 'snapshot', managerId: this.managerId, terminals: [...this.slots.values()].map(slot => this.summary(slot)) });
          this.metadata.add(sink);
          return () => { this.metadata.delete(sink); };
        },
      },
    };
  }
}
