import { ChevronLeftIcon, ChevronRightIcon, PinIcon, PinOffIcon, PlayIcon } from 'lucide-react';
import { useId, useRef, useState, type ReactNode } from 'react';

import { Button } from '~/components/ui/button';
import { Dialog, DialogDescription, DialogHeader, DialogPopup, DialogTitle } from '~/components/ui/dialog';
import { supportsHarnessTitle } from '../../hoh-host/chat-title';
import type { HomeEntry } from '../../hoh-host/threads';
import { RenameChatTitleButton } from './ChatTitles';
import { MarkReviewDone, openQuickView } from './QuickViewDialog';
import { reviewStartedAt } from './home-review-queue';
import { startReviewSequence } from './review-sequence';

interface Props<T extends HomeEntry> {
  title: string;
  waiting: T[];
  pinned: T[];
  mark(entry: T, featured?: boolean): ReactNode;
  label(entry: T): string;
  elapsed(from: number): string;
  pin(entry: T, pinned: boolean): Promise<void>;
  complete(threadId: string, turnOrdinal: number): Promise<boolean>;
}

export function HomeReviewCarousel<T extends HomeEntry>({ title, waiting, pinned, mark, label, elapsed, pin, complete }: Props<T>) {
  const heading = useId();
  const pinnedHeading = useId();
  const seeAllTrigger = useRef<HTMLButtonElement>(null);
  const [selected, select] = useState<string>();
  const [showAll, setShowAll] = useState(false);
  const [pinning, setPinning] = useState<string>();
  const index = Math.max(0, waiting.findIndex(entry => entry.id === selected));
  const count = waiting.length;
  const active = waiting[index];
  const step = (offset: number) => waiting[(index + count + offset) % count];
  const openReview = (trigger: HTMLButtonElement | null, threadId?: string) => {
    const home = trigger?.closest<HTMLElement>('[data-hoh-home-body]');
    startReviewSequence({ focus: () => (trigger?.isConnected ? trigger : home)?.focus() }, threadId);
  };
  const togglePin = async (entry: T, pinned: boolean) => {
    setPinning(entry.id);
    try { await pin(entry, pinned); } finally { setPinning(undefined); }
  };

  const renderCard = (entry: T, position: 'previous' | 'active' | 'next') => {
    const selected = position === 'active';
    return (
      <article key={entry.id} className="hoh-review__card" data-position={position}>
        {selected ? <span className="hoh-review__face" aria-hidden /> : null}
        <button className="hoh-review__open" type="button" aria-label={`${selected ? 'Open' : 'Select'} ${entry.title}`}
          onClick={(event) => selected ? openReview(event.currentTarget, entry.id) : select(entry.id)} />
        <span className="hoh-review__mark">{mark(entry, selected)}</span>
        <div className="hoh-review__intro">
          <h3>{entry.title}</h3>
          <span className="hoh-review__status">{label(entry)}</span>
        </div>
        <span className="hoh-review__elapsed">{elapsed(reviewStartedAt(entry))}</span>
        {selected ? (
          <>
            <div className="hoh-review__card-actions">
              {supportsHarnessTitle(entry.providerInstanceId) ? <RenameChatTitleButton threadId={entry.id} title={entry.title} /> : null}
              <Button variant="ghost" size="icon-xs" aria-label={`Pin ${entry.title}`}
                disabled={pinning !== undefined} onClick={() => void togglePin(entry, true)}><PinIcon aria-hidden /></Button>
            </div>
            {entry.canComplete && !entry.request ? (
              <MarkReviewDone key={`${entry.id}:${entry.turnOrdinal}`} entry={entry} complete={complete} className="hoh-review__done" />
            ) : null}
          </>
        ) : null}
      </article>
    );
  };

  return (
    <>
      {active ? (
        <section className="hoh-review" aria-labelledby={heading} aria-roledescription="carousel">
          <header className="hoh-review__header">
            <h2 id={heading}>{title} <span className="hoh-review__count">{count}</span></h2>
            <div className="hoh-review__header-actions">
              <Button variant="ghost" size="icon-xs" aria-label="Play review queue"
                onClick={(event) => openReview(event.currentTarget)}><PlayIcon aria-hidden /></Button>
              <Button ref={seeAllTrigger} variant="ghost" size="sm" onClick={() => setShowAll(true)}>See all tasks <ChevronRightIcon aria-hidden /></Button>
            </div>
          </header>
          <div className="hoh-review__deck">
            {count > 1 ? <Button className="hoh-review__arrow" variant="outline" size="icon-sm" aria-label="Previous task"
              onClick={() => select(step(-1).id)}><ChevronLeftIcon aria-hidden /></Button> : null}
            <div className="hoh-review__cards" data-single={count === 1 || undefined}>
              {count > 2 ? renderCard(step(-1), 'previous') : null}
              {renderCard(active, 'active')}
              {count > 1 ? renderCard(step(1), 'next') : null}
            </div>
            {count > 1 ? <Button className="hoh-review__arrow" variant="outline" size="icon-sm" aria-label="Next task"
              onClick={() => select(step(1).id)}><ChevronRightIcon aria-hidden /></Button> : null}
          </div>
          {count > 1 ? <div className="hoh-review__positions" aria-label="Task position">
            {count <= 9 ? waiting.map((entry, position) => (
              <button key={entry.id} type="button" aria-label={`Show task ${position + 1}: ${entry.title}`}
                aria-current={position === index ? 'true' : undefined} onClick={() => select(entry.id)} />
            )) : <span>{index + 1} / {count}</span>}
          </div> : null}
          <Dialog open={showAll} onOpenChange={setShowAll}>
            <DialogPopup>
              <DialogHeader>
                <DialogTitle>{title}</DialogTitle>
                <DialogDescription>{count} waiting chats</DialogDescription>
              </DialogHeader>
              <ul className="hoh-review__all">
                {waiting.map(entry => <li key={entry.id}>
                  <Button variant="ghost" onClick={() => { setShowAll(false); openReview(seeAllTrigger.current, entry.id); }}>{entry.title}</Button>
                  <span>{label(entry)}</span>
                </li>)}
              </ul>
            </DialogPopup>
          </Dialog>
        </section>
      ) : null}
      {pinned.length ? (
        <section className="hoh-review__pinned" aria-labelledby={pinnedHeading}>
          <h2 id={pinnedHeading}>Pinned <span className="hoh-review__count">{pinned.length}</span></h2>
          <div className="hoh-review__pinned-grid">
            {pinned.map(entry => <article key={entry.id}>
              <button className="hoh-review__pinned-open" type="button" onClick={() => openQuickView(entry.id)}>
                {mark(entry)} <span><strong>{entry.title}</strong><small>{label(entry)}</small></span>
              </button>
              <Button variant="ghost" size="icon-xs" aria-label={`Unpin ${entry.title}`}
                disabled={pinning !== undefined} onClick={() => void togglePin(entry, false)}><PinOffIcon aria-hidden /></Button>
            </article>)}
          </div>
        </section>
      ) : null}
    </>
  );
}
