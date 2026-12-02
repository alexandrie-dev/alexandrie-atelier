import { createRoot } from 'react-dom/client';
import { SidebarMenu, SidebarProvider } from '../src/t3/base/web/components/ui/sidebar';
import { SidebarUpdateButton } from '../src/t3-entry/hoh-screens/SidebarUpdateButton';
import { DesktopUpdateNotice } from '../src/t3-entry/DesktopUpdateNotice';
import { desktopUpdate, checkForUpdate, type UpdateState } from '../src/t3-entry/desktop-update';
import { toastManager } from '../src/t3/base/web/components/ui/toast';
import '../src/styles/tokens.css';

document.body.classList.add('hoh-page');
createRoot(document.getElementById('root')!).render(
  <SidebarProvider>
    <SidebarMenu>
      <DesktopUpdateNotice />
      <SidebarUpdateButton />
    </SidebarMenu>
  </SidebarProvider>,
);

const updateNotices: Record<string, unknown>[] = [];
const addToast = toastManager.add.bind(toastManager);
toastManager.add = (notice) => {
  updateNotices.push({ ...notice });
  return addToast(notice);
};

Object.assign(window, {
  __updateNotices: updateNotices,
  setUpdateFixtureState: (state: UpdateState) => desktopUpdate.setState(state, true),
  getUpdateFixtureState: () => desktopUpdate.getState(),
  runUpdateFixtureCheck: (result: UpdateState) => {
    window.__nextUpdateCheck = result;
    return checkForUpdate();
  },
});

declare global {
  interface Window {
    __nextUpdateCheck?: UpdateState;
    __updateNotices: Record<string, unknown>[];
    runUpdateFixtureCheck: (result: UpdateState) => Promise<UpdateState | undefined>;
  }
}
