import { readUsagePagePreferences } from '~/components/usage/usagePagePreferences';
import { useEffect, useId, useState, type CSSProperties } from 'react';
import type { ExecutorLimitsResult } from '../../protocol';
import { readLimits } from './limits-client';

const PROVIDERS = [
  { id: 'codex', label: 'Codex', color: 'var(--atelier-meter-codex)' },
  { id: 'claude', label: 'Claude', color: 'var(--atelier-meter-claude)' },
  { id: 'kimi', label: 'Kimi', color: 'var(--atelier-meter-kimi)' },
] as const;

/** A quiet summary of the most constrained window; detailed windows live on Usage. */
export function UsageDock({ onOpen }: { onOpen: () => void }) {
  const summaryId = useId();
  const [providers] = useState(() => {
    const hidden = new Set<string>(readUsagePagePreferences().hiddenProviders);
    return PROVIDERS.filter(provider => !hidden.has(provider.id));
  });
  const [limits, setLimits] = useState<Partial<Record<typeof PROVIDERS[number]['id'], ExecutorLimitsResult>>>({});
  useEffect(() => {
    let disposed = false;
    const refresh = () => {
      if (document.visibilityState === 'hidden') return;
      for (const { id } of providers) void readLimits(id).then(result => {
        if (!disposed) setLimits(previous => ({ ...previous, [id]: result }));
      });
    };
    refresh();
    const timer = window.setInterval(refresh, 60_000);
    document.addEventListener('visibilitychange', refresh);
    return () => { disposed = true; clearInterval(timer); document.removeEventListener('visibilitychange', refresh); };
  }, [providers]);
  const meters = providers.map(provider => {
    const result = limits[provider.id];
    const values = result?.state === 'available' ? result.windows.map(item => item.remainingPercent).filter(Number.isFinite) : [];
    const value = values.length ? Math.max(0, Math.min(100, Math.min(...values))) : null;
    const caption = value === null ? `${provider.label}: usage unavailable` : `${provider.label}: ${Math.round(value)}% remaining`;
    return { ...provider, value, caption };
  });
  return (
    <button type="button" className="hoh-usage-dock" onClick={onOpen}
      aria-label="Usage" aria-describedby={summaryId}>
      <span className="hoh-usage-dock__heading" data-hoh-rail-label="">{meters.length ? 'Available capacity' : 'Usage'} <span>↗</span></span>
      <span className="hoh-usage-dock__meters">
        {meters.map(({ id, label, color, value, caption }) => {
          return <span key={id} className="hoh-usage-dock__meter" title={caption} aria-label={caption}
            style={{ '--meter-color': color } as CSSProperties}>
            <span className="hoh-usage-dock__ring">
              <svg viewBox="0 0 40 40" aria-hidden="true"><circle cx="20" cy="20" r="16" />
                {value !== null && <circle cx="20" cy="20" r="16" pathLength="100" strokeDasharray={`${value} 100`} />}
              </svg>
              <span>{value === null ? '—' : <>{Math.round(value)}<small>%</small></>}</span>
            </span>
            <span className="hoh-usage-dock__label" data-hoh-rail-label="">{label}</span>
          </span>;
        })}
      </span>
      <span id={summaryId} className="sr-only">{meters.map(meter => meter.caption).join('. ')}</span>
    </button>
  );
}
