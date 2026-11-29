import type { EngineNotification } from './engine.ts';
import { contentText } from './threads.ts';

const MAX_REPLY_LENGTH = 128 * 1024;
const MAX_PENDING = 32;
const RASTER_EXTENSION = /\.(?:gif|jpe?g|png|webp)$/i;
type Capture = { sessionId: string; path: string };

/** Capture completed replies even when their images are offscreen and the timeline is lazy. */
export function createImageSnapshotCapture(
  imageSources: (markdown: string) => readonly string[],
  absolutePath: (source: string) => string | undefined,
  save: (image: Capture) => Promise<unknown>,
): (notification: EngineNotification) => void {
  const pending = new Map<string, Capture>();
  let running = false;
  async function drain() {
    running = true;
    for (const [key, image] of pending) {
      try { await save(image); } catch { /* The ordinary preview can still read the source. */ }
      pending.delete(key);
    }
    running = false;
  }
  return notification => {
    const { sessionId, event } = notification.params ?? {};
    if (notification.method !== 'session.event' || event?.type !== 'assistant/message'
      || typeof sessionId !== 'string' || pending.size >= MAX_PENDING) return;
    const text = contentText(event.data?.message?.content);
    if (text.length > MAX_REPLY_LENGTH || !/!\[|<img[\s/>]/i.test(text)) return;
    try {
      for (const source of imageSources(text)) {
        const path = absolutePath(source);
        if (path?.startsWith('/') && path.length <= 4096 && RASTER_EXTENSION.test(path)) {
          pending.set(JSON.stringify([sessionId, path]), { sessionId, path });
          if (pending.size >= MAX_PENDING) break;
        }
      }
    } catch { /* A malformed reply must not interrupt notification delivery. */ }
    if (!running && pending.size > 0) void drain();
  };
}
