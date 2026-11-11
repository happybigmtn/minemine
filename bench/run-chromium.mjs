#!/usr/bin/env node
// Runs the benchmark page in headless Chromium with the processor throttled, as a
// stand-in for a phone. No phone is measured by this: Chromium's throttle pauses the
// page's thread for a fixed share of the time on this machine's processor, which says
// nothing of a phone's own processor, memory or heat.
//
//   node run-chromium.mjs [--rates 1,4,6] [--piece 180000] [--seconds 3] [--runs 5] [--chrome /path/to/chrome]
//                       [--flags "extra flags for Chromium"]
//
// Needs no packages: it serves web/ itself and speaks the DevTools protocol over Node's
// own WebSocket. Build first with ./build-web.sh.

import { createServer } from 'node:http';
import { readFile, mkdtemp, rm, mkdir } from 'node:fs/promises';
import { existsSync, readdirSync } from 'node:fs';
import { spawn } from 'node:child_process';
import { dirname, join, extname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { homedir } from 'node:os';

const here = dirname(fileURLToPath(import.meta.url));
const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => (a.startsWith('--') ? [...acc, [a.slice(2), all[i + 1]]] : acc), []),
);
const rates = (args.rates ?? '1,4,6').split(',').map(Number);
const piece = Number(args.piece ?? 180000);
const seconds = Number(args.seconds ?? 3);
const runs = Number(args.runs ?? 5);

function findChrome() {
  if (args.chrome) return args.chrome;
  const cache = join(homedir(), '.cache', 'ms-playwright');
  if (existsSync(cache)) {
    for (const dir of readdirSync(cache).filter((d) => d.startsWith('chromium-')).sort().reverse()) {
      const bin = join(cache, dir, 'chrome-linux64', 'chrome');
      if (existsSync(bin)) return bin;
    }
  }
  for (const bin of ['/usr/bin/chromium', '/usr/bin/chromium-browser', '/usr/bin/google-chrome']) {
    if (existsSync(bin)) return bin;
  }
  throw new Error('no Chromium found; pass --chrome');
}

const types = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };
const server = createServer(async (req, res) => {
  const path = new URL(req.url, 'http://x').pathname;
  const file = join(here, 'web', path === '/' ? 'index.html' : path.slice(1));
  try {
    const body = await readFile(file);
    res.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream' });
    res.end(body);
  } catch {
    res.writeHead(404);
    res.end();
  }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const origin = `http://127.0.0.1:${server.address().port}`;

// The browser's profile goes in a scratch directory under this one, removed at the end.
await mkdir(join(here, 'scratch'), { recursive: true });
const profile = await mkdtemp(join(here, 'scratch', 'chromium-'));
const chromePath = findChrome();
const chrome = spawn(chromePath, [
  '--headless=new', '--no-sandbox', '--disable-gpu', '--remote-debugging-port=0',
  `--user-data-dir=${profile}`, '--no-first-run', '--disable-background-timer-throttling',
  ...(args.flags ? args.flags.split(' ') : []), 'about:blank',
], { stdio: ['ignore', 'ignore', 'pipe'] });
const wsUrl = await new Promise((resolve, reject) => {
  let err = '';
  chrome.stderr.on('data', (d) => {
    err += d;
    const m = /DevTools listening on (ws:\/\/\S+)/.exec(err);
    if (m) resolve(m[1]);
  });
  chrome.on('exit', () => reject(new Error(`Chromium exited: ${err}`)));
});

const ws = new WebSocket(wsUrl);
await new Promise((r) => (ws.onopen = r));
let nextId = 1;
const waiting = new Map();
ws.onmessage = (e) => {
  const msg = JSON.parse(e.data);
  if (msg.id && waiting.has(msg.id)) {
    const { resolve, reject } = waiting.get(msg.id);
    waiting.delete(msg.id);
    msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result);
  }
};
const send = (method, params = {}, sessionId) =>
  new Promise((resolve, reject) => {
    const id = nextId++;
    waiting.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });

try {
  const version = await send('Browser.getVersion');
  const results = [];
  for (const rate of rates) {
    const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
    await send('Emulation.setCPUThrottlingRate', { rate }, sessionId);
    // The measurements run on the page's own thread, which is the thread the throttle slows.
    await send('Page.navigate', { url: `${origin}/?thread=main&auto=1&piece=${piece}&seconds=${seconds}&runs=${runs}` }, sessionId);
    let report = null;
    for (let i = 0; i < 1200 && !report; i++) {
      await new Promise((r) => setTimeout(r, 500));
      const { result } = await send('Runtime.evaluate', { expression: 'JSON.stringify(window.__results ?? null)', returnByValue: true }, sessionId);
      report = JSON.parse(result.value);
    }
    await send('Target.closeTarget', { targetId });
    if (!report || report.error) throw new Error(`rate ${rate}: ${report?.error ?? 'no result'}`);
    const q = report.quick;
    results.push({ rate, ...q });
    console.log(
      `throttle=${rate} js_loop_per_second=${q.spin.per_second} b28_per_second=${q.b28.per_second} b28_runs=${q.b28.runs.join('/')} ` +
        `b32_per_second=${q.b32.per_second} b32_runs=${q.b32.runs.join('/')} b64_per_second=${q.b64.per_second} bigint_per_second=${q.bigint.per_second} bigint_runs=${q.bigint.runs.join('/')} piece_t=${q.piece.t} ` +
        `piece_seconds=${q.piece.delay_seconds} piece_with_proof_seconds=${q.piece.delay_with_proof_seconds} ` +
        `verify_ms=${(q.piece.verify_seconds * 1000).toFixed(3)}`,
    );
  }
  console.log(`browser=${version.product} piece=${piece}`);
} finally {
  await cleanUp();
}

async function cleanUp() {
  ws.close();
  server.close();
  if (chrome.exitCode === null) {
    chrome.kill();
    await new Promise((r) => chrome.on('exit', r));
  }
  await rm(join(here, 'scratch'), { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
