export function createPanelQueueDelivery(send, onError = () => {}, retryDelay = 1000) {
  let latest = null;
  let delivered = '';
  let revision = 0;
  let sending = false;
  let disposed = false;
  let retryTimer;

  async function flush() {
    if (disposed || sending || !latest || latest.serialized === delivered) return;
    sending = true;
    const current = latest;
    try {
      await send(++revision, current.queue);
      delivered = current.serialized;
    } catch (error) {
      onError(error);
      if (!disposed && retryTimer === undefined) {
        retryTimer = setTimeout(() => {
          retryTimer = undefined;
          void flush();
        }, retryDelay);
      }
    } finally {
      sending = false;
      if (!disposed && latest && latest.serialized !== delivered && retryTimer === undefined) void flush();
    }
  }

  return {
    publish(queue) {
      latest = { serialized: JSON.stringify(queue), queue };
      void flush();
    },
    dispose() {
      disposed = true;
      if (retryTimer !== undefined) clearTimeout(retryTimer);
      retryTimer = undefined;
    },
  };
}
