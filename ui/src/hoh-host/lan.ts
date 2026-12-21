import { Channel, invoke } from '@tauri-apps/api/core';
import { WsRpcGroup } from '@t3tools/contracts';
import { Schema } from 'effect';
import { browserProof, browserSession } from './browserSession.ts';
import { installHohFetch } from './http.ts';
import type { HohHost } from './host.ts';
import { installHohWebSocket, socketMatcher, type WireConnector } from './socket.ts';
import { WireServer, type WireConnection } from './wire.ts';

type HostEvent =
  | { type: 'open' | 'close'; connection: string }
  | { type: 'frame'; connection: string; sequence: number; text: string };
type ClientEvent = { type: 'close' } | { type: 'frame'; sequence: number; text: string };
type Pipe = 'lan_host_pipe' | 'lan_client_pipe';

const TIMELINE = 'atelier.lan.timeline';
const timelineInput = Schema.Struct({
  threadId: Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(512)),
  cursor: Schema.optional(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))),
  throughEntryId: Schema.optional(Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(512))),
  view: Schema.optional(Schema.Literals(['conversation', 'activity', 'work'])),
});

export function decodeLanPayload(method: string, payload: unknown) {
  const schema = method === TIMELINE ? timelineInput : WsRpcGroup.requests.get(method)?.payloadSchema;
  if (!schema) throw new Error('Unknown Atelier LAN request.');
  return Schema.decodeUnknownSync(schema as Schema.Decoder<unknown>)(payload);
}

/** Send in order and allow one IPC invocation at a time per connection. */
function frameWriter(command: Pipe, connection: string, failed: () => void) {
  let closed = false;
  let sending = false;
  let characters = 0;
  const pending: string[] = [];
  function close() {
    closed = true;
    pending.length = 0;
    characters = 0;
  }
  async function sendPending() {
    if (sending) return;
    sending = true;
    try {
      while (!closed && pending.length) {
        const text = pending.shift()!;
        characters -= text.length;
        await invoke(command, { connection, action: { type: 'send', text } });
      }
    } catch {
      if (!closed) failed();
    } finally {
      sending = false;
    }
  }
  return {
    close,
    send(text: string) {
      if (closed) return;
      if (pending.length >= 24 || characters + text.length > 8 * 1024 * 1024) { failed(); return; }
      pending.push(text);
      characters += text.length;
      void sendPending();
    },
  };
}

function closePipe(command: Pipe, connection: string) {
  void invoke(command, { connection, action: { type: 'close' } }).catch(() => undefined);
}

export function attachLanHost(host: HohHost) {
  const handlers = host.lanHandlers();
  const connections = new Map<string, WireConnection>();
  const events = new Channel<HostEvent>();
  events.onmessage = event => {
    const connection = event.connection;
    if (event.type === 'open') {
      const disconnect = () => {
        connections.get(connection)?.close();
        connections.delete(connection);
        closePipe('lan_host_pipe', connection);
      };
      const writer = frameWriter('lan_host_pipe', connection, disconnect);
      const wire = new WireServer(handlers, { lan: { maxPending: 64, decode: decodeLanPayload, disconnect } })
        .connect(writer.send);
      connections.set(connection, { receive: wire.receive, close: () => { wire.close(); writer.close(); } });
      return;
    }
    const wire = connections.get(connection);
    if (event.type === 'frame') {
      try { wire?.receive(event.text); } finally {
        void invoke('lan_host_pipe', { connection, action: { type: 'processed', sequence: event.sequence } }).catch(() => undefined);
      }
      return;
    }
    wire?.close();
    connections.delete(connection);
  };
  return invoke<void>('lan_host_watch', { events });
}

type Pending = { done: (value: unknown) => void; timer: ReturnType<typeof setTimeout> };

type PipeWriter = { send: (text: string) => void; close: () => void };
type OpenPipe = (receive: (text: string) => void, disconnected: () => void) => Promise<PipeWriter>;

const nativePipe: OpenPipe = async (receive, disconnected) => {
  const events = new Channel<ClientEvent>();
  let earlyClose = false;
  events.onmessage = event => { if (event.type === 'close') earlyClose = true; };
  const connection = await invoke<string>('lan_client_watch', { events });
  const writer = frameWriter('lan_client_pipe', connection, disconnected);
  const close = () => {
    writer.close();
    closePipe('lan_client_pipe', connection);
  };
  if (earlyClose) { close(); throw new Error('The Atelier connection closed.'); }
  events.onmessage = event => {
    if (event.type === 'close') { disconnected(); return; }
    try { receive(event.text); } finally {
      void invoke('lan_client_pipe', { connection, action: { type: 'processed', sequence: event.sequence } }).catch(disconnected);
    }
  };
  return { send: writer.send, close };
};

function browserPipe(): OpenPipe {
  // Capture before the T3 adapter replaces the global constructor.
  const Socket = globalThis.WebSocket;
  return (receive, disconnected) => new Promise((resolve, reject) => {
    const socket = new Socket('wss://' + location.host + '/atelier/v1/browser/control');
    socket.onopen = () => {
      socket.send(browserProof());
      resolve({
        send: text => socket.send(text),
        close: () => { socket.onclose = null; socket.close(); },
      });
    };
    socket.onmessage = event => receive(event.data);
    socket.onclose = () => {
      reject(new Error('The Atelier connection closed.'));
      disconnected();
      // Reconnect after transient transport failures. Clear the workspace on revocation.
      void browserSession('session').then(response => {
        if (response.status === 401) location.replace('/');
      }).catch(() => undefined);
    };
  });
}

export function installLanClient(browser = false) {
  const open = browser ? browserPipe() : nativePipe;
  let timeline: ((input: unknown) => Promise<unknown>) | undefined;
  const connector: WireConnector = {
    async connect(receive, disconnected) {
      const pending = new Map<string, Pending>();
      const writer = await open(text => {
        const frame = JSON.parse(text);
        if (typeof frame.requestId === 'string' && frame.requestId.startsWith('lan-')) {
          const request = pending.get(frame.requestId);
          if (request) {
            pending.delete(frame.requestId);
            clearTimeout(request.timer);
            request.done(frame.exit?._tag === 'Success' ? frame.exit.value ?? undefined : undefined);
          }
        } else receive(text);
      }, disconnected);
      const readTimeline = (payload: unknown) => new Promise<unknown>(done => {
        const id = 'lan-' + crypto.randomUUID();
        const timer = setTimeout(() => {
          pending.delete(id);
          writer.send(JSON.stringify({ _tag: 'Interrupt', requestId: id }));
          done(undefined);
        }, 12_000);
        pending.set(id, { done, timer });
        writer.send(JSON.stringify({ _tag: 'Request', tag: TIMELINE, id, payload }));
      });
      timeline = readTimeline;
      const close = () => {
        if (timeline === readTimeline) timeline = undefined;
        writer.close();
        for (const { done, timer } of pending.values()) { clearTimeout(timer); done(undefined); }
        pending.clear();
      };
      return { receive: writer.send, close };
    },
  };
  const matches = socketMatcher('hoh.local');
  installHohFetch(matches, globalThis, (threadId, cursor, throughEntryId, view) =>
    timeline ? timeline({ threadId, cursor, throughEntryId, view }) : Promise.resolve(undefined),
  undefined, { lanClient: true });
  installHohWebSocket(connector, matches);
}
