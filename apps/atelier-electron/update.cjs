'use strict';

const { spawn } = require('node:child_process');
const { existsSync, readFileSync, writeFileSync } = require('node:fs');
const { join, dirname, basename } = require('node:path');
const { createInterface } = require('node:readline');

function createUpdater(root, send, restart) {
  const marker = join(root, '.atelier-release.json');
  const version = require('./package.json').version;
  let trial = process.env.ATELIER_UPDATE_TRIAL;
  let rollback = process.env.ATELIER_UPDATE_ROLLBACK === '1';
  delete process.env.ATELIER_UPDATE_TRIAL;
  delete process.env.ATELIER_UPDATE_ROLLBACK;
  let offer, worker, pending, view, engineReady = false, stable;

  function releases() {
    const repo = existsSync(marker) ? JSON.parse(readFileSync(marker)).repo : 'alexandrie-dev/alexandrie-atelier';
    if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) throw Error('Invalid release repository');
    return 'https://github.com/' + repo + '/releases';
  }

  function run(install, { expectedVersion, onProgress } = {}) {
    if (worker) throw Error('Atelier is already checking or installing an update.');
    if (rollback && !install) {
      rollback = false;
      return { kind: 'rolledBack', version };
    }
    if (!existsSync(marker)) return { kind: 'unsupportedInstall' };
    if (!existsSync('/usr/bin/python3')) throw Error('Install Python 3 to update Atelier on Linux.');
    if (install && (!offer || expectedVersion !== offer.version || !/^__CHANNEL__:\d+$/.test(onProgress))) {
      throw Error('Check for updates again before installing.');
    }
    return new Promise((resolve, reject) => {
      const child = spawn('/usr/bin/python3', ['-I', join(root, 'scripts/update-electron.py'), install ? 'install' : 'check'], {
        detached: true, stdio: ['pipe', 'pipe', 'ignore'], cwd: '/',
      });
      worker = child;
      child.stdin.on('error', () => {});
      child.once('error', reject);
      child.once('close', () => {
        if (worker === child) worker = undefined;
        reject(Error('The Atelier update helper exited unexpectedly.'));
      });
      if (install) child.stdin.write(JSON.stringify(offer) + '\n');
      else child.stdin.end();
      createInterface({ input: child.stdout }).on('line', line => {
        let msg;
        try { msg = JSON.parse(line); } catch { return reject(Error('Invalid update response.')); }
        if (msg.progress) return send({ channel: onProgress, payload: msg.progress });
        if (msg.error) return reject(msg.error);
        if (!msg.result?.kind) return reject(Error('Invalid update response.'));
        if (!install) offer = msg.offer;
        if (msg.result.kind === 'restarting') {
          pending = child;
          setImmediate(restart);
        } else {
          worker = undefined;
        }
        resolve(msg.result);
      });
    });
  }

  function readiness() {
    clearTimeout(stable);
    if (!trial || !view || !engineReady) return;
    stable = setTimeout(() => {
      const state = join(dirname(root), '.' + basename(root) + '.update');
      try { writeFileSync(join(state, 'ready'), trial, { flag: 'wx', mode: 0o600 }); }
      catch { /* The supervisor rolls back if it cannot confirm startup. */ }
      trial = undefined;
    }, 1000);
  }

  return {
    releases, run,
    uiReady(status, engine) {
      if (!trial || status.legacy) return;
      if (status.ready) view = status.view;
      else if (view === status.view) view = undefined;
      readiness();
      if (view) void engine.invoke('engine_request', { method: 'app/engine-status', params: {} })
        .then(value => { engineReady = value.state === 'ready'; readiness(); }, () => {});
    },
    engineStatus(status) {
      engineReady = status.state === 'ready';
      readiness();
    },
    async shutdown() {
      clearTimeout(stable);
      if (!pending) return worker?.kill();
      await new Promise(resolve => {
        pending.stdin.once('close', resolve);
        pending.stdin.end(JSON.stringify({ restart: process.argv.slice(1) }) + '\n', resolve);
      });
    },
  };
}

module.exports = { createUpdater };
