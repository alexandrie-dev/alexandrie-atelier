import { useEffect, useId, useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import { useSidebar } from '~/components/ui/sidebar';
import { pages } from './pages';
import './home-design.css';

let active = false;
const listeners = new Set<() => void>();
const subscribe = (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener); }; };
const snapshot = () => active;
function publish(next: boolean) {
  if (active === next) return;
  active = next;
  for (const listener of listeners) listener();
}
export function useHomeDesign() { return useSyncExternalStore(subscribe, snapshot, () => false); }

/** Scope the approved material and compact navigation to the primary Home only. */
export function HomeDesign() {
  const marker = useRef<SVGSVGElement>(null);
  const { open, isMobile, setOpen } = useSidebar();
  const originalOpen = useRef(open);
  const overlay = useSyncExternalStore(pages.subscribe, pages.current, () => null);
  const gradientId = `home-steel-${useId().replaceAll(':', '')}`;
  useLayoutEffect(() => {
    const shell = marker.current?.closest<HTMLElement>('[data-hoh-shell]');
    // A Home rendered inside a portaled preview must not change the main navigation.
    if (!shell || overlay) return;
    const before = originalOpen.current;
    shell.setAttribute('data-hoh-home-design', '');
    shell.style.setProperty('--home-icon-stroke', `url(#${gradientId})`);
    publish(true);
    if (!isMobile) setOpen(false);
    return () => {
      shell.removeAttribute('data-hoh-home-design');
      shell.style.removeProperty('--home-icon-stroke');
      publish(false);
      if (!isMobile) setOpen(before);
    };
  }, [gradientId, isMobile, overlay, setOpen]);
  useEffect(() => {
    if (!active || isMobile || !open || overlay) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || !(event.target instanceof Element)) return;
      const sidebar = event.target.closest('[data-app-sidebar]');
      if (!sidebar) return;
      event.preventDefault();
      setOpen(false);
      sidebar.querySelector<HTMLButtonElement>('.hoh-side__recent-trigger')?.focus();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [isMobile, open, overlay, setOpen]);
  return (
    <svg ref={marker} width="0" height="0" className="hoh-home-design-defs" aria-hidden="true" focusable="false">
      <defs><linearGradient id={gradientId} gradientUnits="userSpaceOnUse" x1="0" y1="24" x2="24" y2="0">
        <stop stopColor="var(--home-icon-low)" />
        <stop offset=".38" stopColor="var(--home-icon-mid)" />
        <stop offset=".67" stopColor="var(--home-icon-high)" />
        <stop offset="1" stopColor="var(--home-icon-end)" />
      </linearGradient></defs>
    </svg>
  );
}
