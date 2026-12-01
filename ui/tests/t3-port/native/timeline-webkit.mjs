// Optional local check: xvfb-run -a node ui/tests/t3-port/native/timeline-webkit.mjs
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';
import { atelierAliases } from '../vitest.config.mjs';

const ui = fileURLToPath(new URL('../../../', import.meta.url));
const fixture = fileURLToPath(new URL('./timeline-webkit.ts', import.meta.url));
const [result] = await build({
  root: ui,
  configFile: false,
  envFile: false,
  publicDir: false,
  logLevel: 'error',
  define: { 'process.env.NODE_ENV': JSON.stringify('production') },
  resolve: { alias: atelierAliases },
  build: {
    write: false,
    minify: false,
    lib: { entry: fixture, name: 'TimelineWebKitFixture', formats: ['iife'] },
  },
});
const script = result.output.find(entry => entry.type === 'chunk').code;
const html = `<!doctype html>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="connect-src 'none'">
<style>
body { margin: 0 }
#outside { display: block; height: 40px }
#timeline { height: 300px; overflow-y: auto }
.spacer { height: 1200px }
iframe { display: block; width: 360px; height: 200px; border: 0 }
</style>
<button id="outside">Outside timeline</button>
<div id="timeline">
  <div class="spacer"></div>
  <iframe title="render" sandbox="" srcdoc="<p>Embedded frame</p>"></iframe>
  <div id="tail" class="spacer"></div>
</div>
<script>window.addEventListener('error', event => { window.fixtureError = event.message; });</script>
<script>
try {
${script.replaceAll('</script', '<\\/script')}
} catch (error) {
  window.fixtureError = String(error) + "\\n" + (error.stack || "");
}
</script>`;
const runner = fileURLToPath(new URL('./timeline-webkit.py', import.meta.url));
const executed = spawnSync('/usr/bin/python3', [runner], {
  input: html,
  env: { ...process.env, GDK_BACKEND: 'x11' },
  stdio: ['pipe', 'inherit', 'inherit'],
  timeout: 30_000,
});
if (executed.error) throw executed.error;
process.exitCode = executed.status ?? 1;
