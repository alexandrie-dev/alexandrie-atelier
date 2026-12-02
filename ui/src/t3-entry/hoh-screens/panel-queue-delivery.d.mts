export interface PanelQueueDelivery<Queue> {
  publish(queue: Queue): void;
  dispose(): void;
}

export declare function createPanelQueueDelivery<Queue>(
  send: (revision: number, queue: Queue) => Promise<unknown>,
  onError?: (error: unknown) => void,
  retryDelay?: number,
): PanelQueueDelivery<Queue>;
