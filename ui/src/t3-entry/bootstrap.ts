import { showBootError } from '../t3/base/web/lib/bootError';
import { installDesktopHost } from './main';

// T3 captures the transport when its main module evaluates. The native platform lookup is asynchronous.
void installDesktopHost()
  .then(() => import('virtual:t3-main'))
  .then(({ startup }) => startup)
  .catch(showBootError);
