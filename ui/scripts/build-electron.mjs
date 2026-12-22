// The compiler's peak for ChatView plus Rolldown's graph exceeds the local
// build cgroup. Run that transform alone first and release its process before
// building the graph. Use the same plugins, input, and production options.
import { fork } from 'node:child_process';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { build, loadConfigFromFile } from 'vite';
import { buildVisualTools } from './visuals/build.mjs';

const mode = 't3';
const chat = resolve('src/t3/base/web/components/ChatView.tsx');
const { config } = await loadConfigFromFile({ command: 'build', mode }, resolve('vite.config.ts'));
const plugins = config.plugins.flat(Infinity);
const overlay = plugins.find(p => p.name === 'hoh-t3-entry');
const compiler = plugins.find(p => p.name === 'vite:react-compiler');
if (!compiler?.transform?.handler || !overlay?.transform) throw Error('Check the T3 transform pipeline');

if (process.send) {
  const source = await readFile(chat, 'utf8');
  const { code } = await overlay.transform(source, chat);
  compiler.configResolved({ isProduction: true });
  const result = await compiler.transform.handler.call({
    environment: { config: { command: 'build', consumer: 'client', build: config.build } },
    warn: message => console.warn(message),
    error: message => { throw Error(message); },
  }, code, chat);
  process.send({ code, result });
} else {
  const child = fork(import.meta.filename, { stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
  let compiled;
  child.once('message', data => { compiled = data; });
  const [status] = await once(child, 'close');
  if (status !== 0 || !compiled) throw Error('ChatView compilation failed');
  const transform = compiler.transform.handler;
  compiler.transform.handler = function (code, id, ...args) {
    if (id !== chat) return transform.call(this, code, id, ...args);
    if (code !== compiled.code) throw Error('ChatView input changed during build');
    return compiled.result;
  };
  await build({ ...config, mode, configFile: false, build: { ...config.build, outDir: process.argv[2] || config.build.outDir } });
  await buildVisualTools(process.argv[2] || config.build.outDir);
}
