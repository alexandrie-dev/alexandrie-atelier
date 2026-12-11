import { Fragment, useId, useState } from 'react';
import { BotIcon, CheckIcon, ChevronDownIcon, CircleXIcon } from 'lucide-react';
import type { ThreadStructure } from '@t3tools/client-runtime/state/models';
import { AgentElapsed } from '../../t3/base/web/components/chat/AgentElapsed';
import { ThreadDetailsControl } from '../../t3/base/web/components/chat/ThreadDetailsControl';
import { threadRelationshipStatusLabel } from '../../t3/base/web/components/chat/ThreadRelationshipIcon';
import { cn } from '../../t3/base/web/lib/utils';
import { isActiveSubagent, subagentPanelRows, subagentPanelWindow } from './subagent-panel';

/** A bounded view of the host's actual Agent/Task calls, across the conversation. */
export function SubagentsPanel({ items }: { items: ThreadStructure['turnItems'] }) {
  const [expanded, setExpanded] = useState(false);
  const listId = useId();
  const rows = subagentPanelRows(items);
  const view = subagentPanelWindow(rows, expanded);
  if (!rows.length) return null;
  const summary = [
    { count: view.active, label: 'working', tone: 'text-info' },
    { count: view.failed, label: 'failed', tone: 'text-destructive' },
    { count: view.done, label: 'done' },
    { count: view.stopped, label: 'stopped' },
    { count: view.idle, label: 'idle' },
  ].filter(entry => entry.count > 0);

  return (
    <section aria-label="Subagents" data-hoh-subagents className="border-t border-border/65 px-2 py-2">
      <ThreadDetailsControl
        className="w-full"
        aria-expanded={expanded}
        aria-controls={listId}
        aria-label={`${expanded ? 'Collapse' : 'Show all'} subagents (${rows.length})`}
        onClick={() => setExpanded(value => !value)}
      >
        <BotIcon aria-hidden className="size-4 text-muted-foreground" />
        <span className="min-w-0 flex-1 text-start text-xs font-medium">Subagents</span>
        <span className="text-xs tabular-nums text-muted-foreground">{rows.length}</span>
        <span className="text-xs text-muted-foreground">{expanded ? 'Collapse' : 'Show all'}</span>
        <ChevronDownIcon aria-hidden className={cn('size-3.5 text-muted-foreground transition-transform motion-reduce:transition-none', !expanded && '-rotate-90')} />
      </ThreadDetailsControl>
      <p className="m-0 px-2.5 pb-1 text-xs tabular-nums text-muted-foreground">
        {summary.map((entry, index) => (
          <Fragment key={entry.label}>
            {index ? ' · ' : null}
            <span className={entry.tone}>{entry.count} {entry.label}</span>
          </Fragment>
        ))}
      </p>
      <ul id={listId} tabIndex={expanded ? 0 : undefined} aria-label="Subagent list" className="m-0 max-h-[min(15rem,35dvh)] list-none overflow-y-auto overscroll-contain rounded-lg p-0 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
        {view.visible.map(agent => {
          const active = isActiveSubagent(agent.status);
          const Icon = agent.status === 'completed' ? CheckIcon : agent.status === 'failed' ? CircleXIcon : BotIcon;
          return (
            <li key={agent.id} className="flex h-8 min-w-0 items-center gap-2 px-2.5 text-xs">
              <Icon aria-hidden className={cn('size-3.5 shrink-0', active ? 'text-info' : agent.status === 'completed' ? 'text-success' : agent.status === 'failed' ? 'text-destructive' : 'text-muted-foreground')} />
              <span className="min-w-0 flex-1 truncate" title={agent.title}>{agent.title}</span>
              <span className="shrink-0 text-muted-foreground">{threadRelationshipStatusLabel(agent.status)}</span>
              <span className="w-9 shrink-0 text-end text-muted-foreground"><AgentElapsed agent={agent} compact /></span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
