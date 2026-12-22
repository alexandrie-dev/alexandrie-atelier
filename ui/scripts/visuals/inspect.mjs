import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { once } from 'node:events';

// Match the T3 browser pool. Queue concurrent previews without dropping any.
const active = new Set();
export async function inspectPage(page, signal) {
  while (active.size >= 2) await Promise.race(active);
  signal.throwIfAborted();
  const result = runBrowser(page, signal);
  const settled = result.then(() => active.delete(settled), () => active.delete(settled));
  active.add(settled);
  return result;
}

async function runBrowser(page, signal) {
  if (!process.versions.electron) throw new Error('HTML preview requires the Atelier browser runtime.');
  const profile = await mkdtemp(join(tmpdir(), 'atelier-visual-'));
  try {
    signal.throwIfAborted();
    const env = { ...process.env };
    delete env.ELECTRON_RUN_AS_NODE;
    // The disposable browser receives the page through a pipe. Never put markup
    // on the command line, open a debugging port or share an Atelier profile.
    const child = spawn(process.execPath, ['--atelier-visual-probe', '--user-data-dir=' + profile,
      '--ozone-platform=headless', '--force-device-scale-factor=1', '--disable-gpu', '--disable-dev-shm-usage', '--no-first-run'], {
      env, cwd: profile, stdio: ['pipe', 'pipe', 'inherit'], timeout: page.widths ? 6000 : 20000, killSignal: 'SIGKILL',
    });
    const abort = () => child.kill('SIGKILL');
    signal.addEventListener('abort', abort, { once: true });
    try {
      const output = [];
      child.stdout.on('data', chunk => output.push(chunk));
      child.stdin.on('error', () => {}); // spawn/close reports the capture failure
      child.stdin.end(JSON.stringify(page));
      const [status] = await once(child, 'close');
      if (status !== 0) throw new Error('The preview browser could not capture this page. You can still use html_render.');
      return JSON.parse(Buffer.concat(output).toString());
    } finally { signal.removeEventListener('abort', abort); }
  } finally { await rm(profile, { recursive: true, force: true, maxRetries: 3 }); }
}
