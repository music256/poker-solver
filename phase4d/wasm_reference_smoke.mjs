// Start an isolated, disposable Chromium session. Only initialize WASM and its worker pool.
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { once } from "node:events";
import assert from "node:assert/strict";

const origin = "http://127.0.0.1:8765";
const profile = await mkdtemp(join(tmpdir(), "d1-wasm-chrome-"));
const chrome = spawn("google-chrome", [
  "--headless=new", "--no-sandbox", "--disable-dev-shm-usage",
  "--disable-background-networking", "--remote-debugging-port=0",
  "--user-data-dir=" + profile, origin,
], { stdio: "ignore" });
const exit = once(chrome, "exit");
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
let socket;
try {
  let endpoint;
  for (let i = 0; i < 150 && !endpoint; ++i) {
    try {
      const [port] = (await readFile(join(profile, "DevToolsActivePort"), "utf8")).split("\n");
      const tabs = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      endpoint = tabs.find(tab => tab.type === "page" && tab.url.startsWith(origin))?.webSocketDebuggerUrl;
    } catch { /* Chromium starts asynchronously */ }
    if (!endpoint) await delay(100);
  }
  assert(endpoint, "Chromium did not open the loopback reference page");
  socket = new WebSocket(endpoint);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });
  const receive = new Promise(resolve => {
    socket.addEventListener("message", e => {
      const response = JSON.parse(e.data);
      if (response.id === 1) resolve(response);
    });
  });
  socket.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: {
    expression: `(async () => {
      await new Promise(resolve => document.readyState === "complete" ? resolve() : addEventListener("load", resolve, {once: true}));
      if (!crossOriginIsolated) throw Error("COOP/COEP isolation missing");
      const binding = await import("/pkg/solver-mt/solver.js");
      const plan = await (await fetch("/wasm_plans.json")).json();
      if (!Object.keys(plan).length) throw Error("Synthetic plans missing");
      await binding.default();
      await binding.initThreadPool(1);
      const game = binding.GameManager.new();
      const version = game.d1_raw_export_version();
      game.free();
      return { version, isolated: crossOriginIsolated, plans: Object.keys(plan).length };
    })()`,
    awaitPromise: true, returnByValue: true,
  }}));
  let timer;
  const deadline = new Promise(resolve => { timer = setTimeout(() => resolve(null), 30000); });
  const response = await Promise.race([receive, deadline]).finally(() => clearTimeout(timer));
  assert(response, "Timed out initializing the module or its worker (no Solve started)");
  assert(!response.error && !response.result?.exceptionDetails, JSON.stringify(response));
  assert.deepEqual(response.result.result.value, { version: 1, isolated: true, plans: 4 });
  console.log("Browser initialized WASM and a worker successfully; D1 raw export version 1; no Solve.");
} finally {
  socket?.close();
  chrome.kill();
  await exit.catch(() => {});
  await rm(profile, { recursive: true, force: true });
  process.exitCode ||= 0;
}
