import { VoiceButton } from '../voice-control/Controls';
import { useLayoutEffect, useRef } from 'react';
import { HomeIcon, ChartNoAxesColumnIcon, LayoutDashboardIcon, MessagesSquareIcon, PanelRightIcon, PuzzleIcon, SquarePenIcon, WrenchIcon } from 'lucide-react';
import { useLocation, useNavigate } from '@tanstack/react-router';

import { SidebarThreadHeader, type SidebarThreadHeaderProps } from '~/components/sidebar/SidebarThreadHeader';
import { SidebarMenuButton, useSidebar } from '~/components/ui/sidebar';
import { PluginLogo } from './PluginLogo';
import { PAGE_TITLES, pages, workspacePage } from './pages';
import { PageLayer, usePage } from './SidebarPages';
import { externalUiError, openExternalUiPanel, useExternalUiCatalog } from './external-ui-sdk';
import { HOH_ENVIRONMENT_ID } from '../../hoh-host/config';
import { toastManager } from '~/components/ui/toast';
import { UsageDock } from './UsageDock';
import { useHomeDesign } from './HomeDesign';
import { SessionImport } from './SessionImport';
import { DesktopUpdateNotice } from '../DesktopUpdateNotice';
import { LanClientConnection, lanAddress } from './LanAccessSettings';

const TOOL_PAGES = [
  ['plugins', PuzzleIcon],
  ['plugin-creator', WrenchIcon],
  ['usage', ChartNoAxesColumnIcon],
] as const satisfies ReadonlyArray<readonly [keyof typeof PAGE_TITLES, typeof PuzzleIcon]>;

export function SidebarTop(props: SidebarThreadHeaderProps) {
  const { onNewThread, newThreadDisabled, newThreadShortcutLabel } = props;
  const page = usePage();
  const { catalog } = useExternalUiCatalog();
  const navigate = useNavigate();
  const onUsage = useLocation({ select: (location) => location.pathname === '/usage' });
  const { isMobile, open, setOpen, setOpenMobile } = useSidebar();
  const homeDesign = useHomeDesign();
  const nav = useRef<HTMLDivElement>(null);

  // The glass belongs to the rail, outside the scrolling list of destinations.
  useLayoutEffect(() => {
    const list = nav.current;
    const rail = list?.closest<HTMLElement>('[data-slot="sidebar-inner"]');
    if (!list || !rail || isMobile || open) return;
    const position = () => {
      const row = list.querySelector('.hoh-side__action[aria-current="page"]')?.getBoundingClientRect();
      const viewport = list.getBoundingClientRect();
      if (!row?.height || row.top < viewport.top || row.bottom > viewport.bottom) {
        rail.removeAttribute('data-hoh-rail-selection');
        return;
      }
      const center = row.top + row.height / 2 - rail.getBoundingClientRect().top;
      rail.style.setProperty('--hoh-rail-y', `${center}px`);
      rail.toggleAttribute('data-hoh-rail-selection', true);
    };
    // Keep the same outline mounted across route changes so the two curves
    // interpolate together. Scroll offsets, unlike route changes, are immediate.
    const onScroll = () => {
      rail.setAttribute('data-hoh-rail-selection', 'scroll');
      position();
    };
    const resize = new ResizeObserver(position);
    const refresh = () => {
      resize.disconnect();
      resize.observe(list);
      for (const child of list.children) resize.observe(child);
      rail.setAttribute('data-hoh-rail-selection', '');
      position();
    };
    const selection = new MutationObserver(refresh);
    selection.observe(list, { subtree: true, childList: true, attributeFilter: ['aria-current'] });
    list.addEventListener('scroll', onScroll);
    refresh();
    return () => {
      selection.disconnect();
      resize.disconnect();
      list.removeEventListener('scroll', onScroll);
      rail.removeAttribute('data-hoh-rail-selection');
      rail.style.removeProperty('--hoh-rail-y');
    };
  }, [isMobile, open]);

  const showMeters = homeDesign && !isMobile && !open;
  const lan = lanAddress();
  const workspaces = catalog?.packages.filter(item => item.workspaceLabel || item.chatPanel) ?? [];
  const workspace = workspaces.find(item => item.workspaceLabel && page === workspacePage(item.id));
  // The native plugin view covers popups to the right of the collapsed sidebar.
  const menuTooltip = (label: string | undefined) => workspace
    ? { children: label, side: 'top' as const, className: 'hoh-side__rail-tip' }
    : label;
  return (
    <div className="hoh-side" data-hoh-sidebar-top="">
      <div ref={nav} className="hoh-side__nav">
        {lan ? <LanClientConnection /> : <DesktopUpdateNotice />}
        {!lan && <PageLayer workspace={workspace} />}
        <SidebarMenuButton type="button" className="hoh-side__action hoh-side__home"
          aria-label="Home" tooltip={menuTooltip('Home')} isActive={homeDesign} aria-current={homeDesign ? 'page' : undefined}
          onClick={() => { pages.close(); if (isMobile) setOpenMobile(false); else setOpen(false); void navigate({ to: '/' }); }}>
          <HomeIcon aria-hidden /><span data-hoh-rail-label="">Home</span>
        </SidebarMenuButton>
        <SidebarMenuButton
          type="button"
          className="hoh-side__action hoh-side__new"
          aria-label="New chat"
          tooltip="New chat"
          disabled={newThreadDisabled}
          onClick={(event) => { pages.close(); onNewThread(event); }}
        >
          <SquarePenIcon aria-hidden />
          <span data-hoh-rail-label="">New chat</span>
          {newThreadShortcutLabel ? <kbd className="hoh-side__kbd" data-hoh-rail-label="">{newThreadShortcutLabel}</kbd> : null}
        </SidebarMenuButton>
        {!lan && <VoiceButton />}
        {!lan && <SessionImport onOpen={(threadId) => {
          pages.close();
          if (isMobile) setOpenMobile(false);
          void navigate({ to: '/$environmentId/$threadId', params: { environmentId: HOH_ENVIRONMENT_ID, threadId } });
        }} />}
        {!lan && <div className="hoh-side__section hoh-side__tools" role="group" aria-label="Tools">
          <div className="hoh-side__group" data-hoh-hide-in-rail="">Tools</div>
          <div>
            {TOOL_PAGES.map(([key, Icon]) => {
              if (showMeters && key === 'usage') return null;
              const label = PAGE_TITLES[key];
              const active = key === 'usage' ? !page && onUsage
                : page === key || (key === 'plugins' && page === 'plugin-marketplace');
              return (
                <SidebarMenuButton
                  key={key}
                  type="button"
                  className="hoh-side__action"
                  aria-label={label}
                  tooltip={menuTooltip(label)}
                  isActive={active}
                  aria-current={active ? 'page' : undefined}
                  data-hoh-page-item={key}
                  onClick={() => {
                    if (isMobile) setOpenMobile(false);
                    if (key === 'usage') {
                      pages.close();
                      void navigate({ to: '/usage' });
                    } else {
                      pages.open(key);
                    }
                  }}
                >
                  <span className="hoh-side__glyph" aria-hidden><Icon size={16} /></span>
                  <span data-hoh-rail-label="">{label}</span>
                </SidebarMenuButton>
              );
            })}
          </div>
        </div>}
        {!lan && workspaces.length > 0 && (
          <div className="hoh-side__section hoh-side__workspaces" role="group" aria-label="Workspaces">
            <div className="hoh-side__group" data-hoh-hide-in-rail="">Workspaces</div>
            {workspaces.map(item => {
              const key = item.workspaceLabel ? workspacePage(item.id) : undefined;
              const label = item.workspaceLabel || item.chatPanel?.sidebarLabel;
              const Icon = key ? LayoutDashboardIcon : PanelRightIcon;
              const active = page === key;
              return (
                <SidebarMenuButton
                  key={item.id}
                  type="button"
                  className="hoh-side__action"
                  aria-label={label}
                  tooltip={menuTooltip(label)}
                  isActive={active}
                  aria-current={active ? 'page' : undefined}
                  data-hoh-page-item={key}
                  onClick={() => {
                    if (isMobile) setOpenMobile(false);
                    if (key) {
                      pages.open(key);
                      return;
                    }
                    pages.close();
                    void openExternalUiPanel(item, (threadId) => {
                      void navigate({ to: '/$environmentId/$threadId',
                        params: { environmentId: HOH_ENVIRONMENT_ID, threadId } });
                    }).catch(error => toastManager.add({
                      type: 'error', title: externalUiError(error, 'The plugin panel could not be opened.'),
                    }));
                  }}
                >
                  <span className="hoh-side__glyph" aria-hidden>
                    <PluginLogo logoKey={`package:${item.id}`} logo={item.logo}><Icon size={16} /></PluginLogo>
                  </span>
                  <span data-hoh-rail-label="">{label}</span>
                </SidebarMenuButton>
              );
            })}
          </div>
        )}
      </div>
      {showMeters && !lan && <UsageDock onOpen={() => {
        pages.close();
        void navigate({ to: '/usage' });
      }} />}
      <div className="hoh-side__section hoh-side__recent">
        <div className="hoh-side__group" data-hoh-hide-in-rail="">Recent chats</div>
        <div data-hoh-hide-in-rail="">
          <SidebarThreadHeader
            {...props}
            showNewThread={false}
            onNewProject={() => { pages.close(); props.onNewProject(); }}
          />
        </div>
        <SidebarMenuButton
          type="button"
          className="hoh-side__action hoh-side__recent-trigger"
          aria-label="Show recent chats"
          tooltip="Recent chats"
          onClick={(event) => {
            const sidebar = event.currentTarget.closest('[data-app-sidebar]');
            setOpen(true);
            sidebar?.querySelector<HTMLButtonElement>('[data-hoh-sidebar-toggle]')?.focus();
          }}
        >
          <MessagesSquareIcon aria-hidden /><span data-hoh-rail-label="">Recent chats</span>
        </SidebarMenuButton>
      </div>
    </div>
  );
}
