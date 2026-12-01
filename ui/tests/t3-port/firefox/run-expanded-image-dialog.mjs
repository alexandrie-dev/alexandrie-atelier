import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { build, preview } from "vite";
import browserConfig from "../vitest.browser.config.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const cacheDir = await mkdtemp(join(tmpdir(), "hoh-firefox-vite-"));
const host = "127.0.0.1";
const snapDriver = "/snap/bin/geckodriver";
const snapFirefox = "/snap/firefox/current/usr/lib/firefox/firefox";
const driverPath = process.env.HOH_GECKODRIVER ?? (existsSync(snapDriver) ? snapDriver : "geckodriver");
const firefoxPath = process.env.HOH_FIREFOX ?? (existsSync(snapFirefox) ? snapFirefox : undefined);
const elementKey = "element-6066-11e4-a52e-4f735466cecf";
let vite;
let driver;
let session;
let endpoint;

async function request(method, path, body) {
  const response = await fetch(endpoint + path, {
    method,
    ...(body === undefined
      ? {}
      : { body: JSON.stringify(body), headers: { "Content-Type": "application/json" } }),
    signal: AbortSignal.timeout(method === "DELETE" ? 5_000 : 90_000),
  }).catch((error) => { throw new Error(`${method} ${path}`, { cause: error }); });
  const result = await response.json();
  if (!response.ok) throw new Error(`${method} ${path}: ${JSON.stringify(result.value)}`);
  return result.value;
}

async function until(description, check) {
  const deadline = Date.now() + 90_000;
  do {
    const value = await check();
    if (value) return value;
    await sleep(50);
  } while (Date.now() < deadline);
  throw new Error(`Timed out waiting for ${description}`);
}

async function evaluate(script) {
  return request("POST", `${session}/execute/sync`, { script, args: [] });
}

async function press(value) {
  await request("POST", `${session}/actions`, {
    actions: [{
      type: "key",
      id: "keyboard",
      actions: [{ type: "keyDown", value }, { type: "keyUp", value }],
    }],
  });
}

async function focusCase(url, modality, focusVisible) {
  await request("POST", `${session}/url`, { url });
  await until("fixture opener", () => evaluate("return !!document.querySelector('#opener')"));
  if (modality === "mouse") {
    const opener = await request("POST", `${session}/element`, {
      using: "css selector", value: "#opener",
    });
    await request("POST", `${session}/element/${opener[elementKey]}/click`, {});
  } else {
    await press("\uE004"); // Tab
    assert.deepEqual(await evaluate(`
      const opener = document.querySelector('#opener');
      return [document.activeElement === opener, opener.matches(':focus-visible')];
    `), [true, true]);
    await press("\uE007"); // Enter
  }
  await until("dialog close button to receive focus", () => evaluate(`
    return document.activeElement?.getAttribute("aria-label") === "Back, close image preview";
  `));
  assert.deepEqual(await evaluate(`
    const { openerTrusted, openerFocusVisible } = document.querySelector('#opener').dataset;
    return [openerTrusted, openerFocusVisible];
  `), ["true", String(focusVisible)]);

  await press("\uE00C"); // Escape
  const restored = await until("dialog to close and restore focus", () => evaluate(`
    const opener = document.querySelector('#opener');
    if (document.querySelector('[role=dialog]') || document.activeElement !== opener) return null;
    return {
      focused: document.activeElement === opener,
      focusVisible: opener.matches(':focus-visible'),
      trustedEscape: document.documentElement.dataset.escapeTrusted === "true",
    };
  `));
  assert.deepEqual(restored, { focused: true, focusVisible, trustedEscape: true });
  console.log(`PASS ${modality} opener + Escape ${JSON.stringify(restored)}`);
}

try {
  const outDir = join(cacheDir, "dist");
  const entry = join(root, "firefox", "expanded-image-dialog.html");
  // Compile the actual renderer before the browser starts its navigation deadline.
  await build({
    root,
    configFile: false,
    cacheDir,
    base: "./",
    logLevel: "warn",
    plugins: browserConfig.plugins,
    resolve: browserConfig.resolve,
    build: { outDir, rolldownOptions: { input: entry } },
  });
  vite = await preview({ root, configFile: false, build: { outDir }, preview: { host, port: 0 } });
  const address = vite.httpServer.address();
  assert.ok(address && typeof address === "object");
  const url = `http://${host}:${address.port}/firefox/expanded-image-dialog.html`;

  const driverArgs = ["--host", host, "--port", "0"];
  if (firefoxPath) driverArgs.push("--binary", firefoxPath);
  driver = spawn(driverPath, driverArgs);
  let logs = "";
  for (const stream of [driver.stdout, driver.stderr]) {
    stream.setEncoding("utf8").on("data", (chunk) => { logs += chunk; });
  }
  let driverError;
  driver.on("error", (error) => { driverError = error; });
  const port = await until("GeckoDriver to listen", () => {
    if (driverError) throw driverError;
    if (driver.exitCode !== null || driver.signalCode !== null) {
      throw new Error(`GeckoDriver exited before listening (${driver.signalCode ?? driver.exitCode})
${logs}`);
    }
    return /Listening on 127\.0\.0\.1:(\d+)/.exec(logs)?.[1];
  });
  endpoint = `http://${host}:${port}`;

  const detail = await request("POST", "/session", {
    capabilities: {
      alwaysMatch: {
        browserName: "firefox",
        pageLoadStrategy: "eager",
        "moz:firefoxOptions": {
          args: ["-headless"],
          prefs: {
            "app.update.enabled": false,
            "browser.search.update": false,
            "browser.startup.homepage_override.mstone": "ignore",
            "datareporting.healthreport.uploadEnabled": false,
            "network.captive-portal-service.enabled": false,
            "network.connectivity-service.enabled": false,
            "toolkit.telemetry.enabled": false,
          },
        },
      },
    },
  });
  session = `/session/${detail.sessionId}`;
  console.log(`Firefox ${detail.capabilities.browserVersion}`);
  await focusCase(url, "mouse", false);
  await focusCase(url, "keyboard", true);
} finally {
  try {
    if (session) await request("DELETE", session).catch(() => {});
    if (driver && driver.exitCode === null && driver.signalCode === null && driver.pid) {
      const closed = once(driver, "exit");
      driver.kill();
      await Promise.race([closed, sleep(5_000, undefined, { ref: false })]);
      if (driver.exitCode === null && driver.signalCode === null) driver.kill("SIGKILL");
    }
  } finally {
    try {
      await vite?.close();
    } finally {
      await rm(cacheDir, { recursive: true, force: true });
    }
  }
}
