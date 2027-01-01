// Run independently with node tests/response.mjs. Only the SSH transport is simulated.
// Edge gets a temporary profile. No OS input, network SSH or clipboard access.
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir, cpus } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { build } from "vite";

const edge = join(process.env["ProgramFiles(x86)"] ?? "C:/Program Files (x86)", "Microsoft/Edge/Application/msedge.exe");
if (!existsSync(edge)) throw new Error("Microsoft Edge required");
const { output } = await build({
  base: "./",
  plugins: [{
    name: "expose-test-panes",
    enforce: "pre",
    transform(code, id) {
      if (id.endsWith("/src/terminal.ts")) return code + "\nwindow.panes = panes;\n";
    },
  }],
  build: { write: false },
});
const css = output.find(f => f.fileName.endsWith(".css")).source;
const js = output.find(f => f.isEntry).code;

function transport() {
  const live = new Map();
  let next = 0;
  const encoder = new TextEncoder();
  window.live = live;
  window.__TAURI_INTERNALS__ = {
    transformCallback: () => ++next,
    async invoke(cmd, args) {
      switch (cmd) {
        case "app_info": return { home: "", version: "test", platform: "windows", portable: true };
        case "sessions_list": return { sessions: [], groups: [] };
        case "settings_get": return null;
        case "ssh_open":
          live.set(args.paneId, args);
          return { username: "test", host: "fixture", port: 22 };
        case "ssh_close": live.delete(args.paneId); break;
        case "ssh_write":
          window.echo(args.paneId, args.data);
          live.get(args.paneId).onData.onmessage(encoder.encode("\x1b7\x1b[1;1H" + args.data + "\x1b8").buffer);
          break;
      }
    },
  };
}

async function benchmark(mode) {
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  const frame = () => new Promise(requestAnimationFrame);
  const now = () => performance.now();
  const percentile = times => {
    times.sort((a, b) => a - b);
    return [50, 95, 99, 100].map(p => +times[Math.ceil(times.length * p / 100) - 1].toFixed(2));
  };
  const panes = [...window.panes.values()];
  if (panes.length !== (mode === "split" ? 3 : 2)) throw new Error("Unexpected pane count");
  const active = panes.at(-1);
  const t = active.term;
  if (document.activeElement !== t.textarea) throw new Error("Wrong terminal focus");
  const streams = mode === "active" ? [active] : mode === "hidden" ? [panes[0]] : panes;
  const generate = now();
  const alt = mode === "alternate";
  const encoder = new TextEncoder();
  const batches = Array.from({ length: 100 }, (_, i) => {
    let chunk = "";
    for (let j = 0; j < 512; j++) {
      const position = alt ? "\x1b[" + (2 + j % (t.rows - 1)) + ";1H\x1b[K" : "\r\n";
      chunk += position + "\x1b[32m" + i + "-" + j + " 한글🐱 0123456789 abcdefghijklmnopqrstuvwxyz\x1b[0m";
    }
    return encoder.encode(chunk + "\x1b]991;" + i + "\x07").buffer;
  });
  const generationMs = +(now() - generate).toFixed(1);
  const flush = (p, data) => new Promise(resolve => p.term.write(data, resolve));
  for (const p of panes) {
    const region = "\x1b[2;" + p.term.rows + "r\x1b[2;1H";
    await flush(p, (alt ? "\x1b[?1049h" : "") + region);
  }
  // End-of-batch markers go through the same parser as the output.
  const counters = streams.map(p => {
    const seen = [];
    const handler = p.term.parser.registerOscHandler(991, value => { seen.push(Number(value)); return true; });
    return { seen, handler };
  });
  const input = [], render = [], paint = [];
  for (let i = 0; i < batches.length; i++) {
    const tag = "echo" + String(i).padStart(3, "0");
    for (const p of streams) window.live.get(p.id).onData.onmessage(batches[i]);
    let start, sent = false, error;
    window.echo = (id, text) => {
      if (id !== active.id || text !== tag || sent) error = new Error("Unexpected input " + id);
      input.push(now() - start);
      sent = true;
    };
    await new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(error ?? new Error("Missing " + tag)), 5000);
      const listener = t.onRender(({ start: first }) => {
        const buf = t.buffer.active;
        if (first !== 0 || !buf.getLine(buf.baseY)?.translateToString(true).startsWith(tag)) return;
        render.push(now() - start);
        clearTimeout(timeout);
        listener.dispose();
        resolve();
      });
      start = now();
      t.input(tag, true);
    });
    await frame();
    if (error) throw error;
    paint.push(now() - start);
  }
  for (const p of panes) await flush(p, (alt ? "\x1b[?1049l" : "") + "\x1b[r");
  for (const { seen, handler } of counters) {
    handler.dispose();
    if (seen.length !== batches.length || seen.some((n, i) => n !== i)) throw new Error("Missing or reordered batch");
  }
  await sleep(150);
  return { mode, generationMs, bytes: batches.reduce((n, b) => n + b.byteLength, 0) * streams.length,
    samples: input.length, input: percentile(input), render: percentile(render), frame: percentile(paint) };
}

const dir = mkdtempSync(join(tmpdir(), "tac-response-"));
const browser = spawn(edge, [
  "--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-background-networking",
  "--remote-debugging-port=0", "--user-data-dir=" + dir, "about:blank",
], { windowsHide: true, stdio: "ignore" });
const ended = new Promise(resolve => browser.once("exit", resolve));
let ws;
try {
  const portFile = join(dir, "DevToolsActivePort");
  for (let i = 0; !existsSync(portFile) && i < 200; i++) await delay(100);
  const port = Number(readFileSync(portFile, "utf8").split("\n")[0]);
  const pages = await fetch("http://127.0.0.1:" + port + "/json").then(r => r.json());
  ws = new WebSocket(pages.find(p => p.type === "page").webSocketDebuggerUrl);
  await new Promise((resolve, reject) => Object.assign(ws, { onopen: resolve, onerror: reject }));
  let serial = 0;
  // All CDP requests are sequential.
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++serial;
    const timer = setTimeout(() => reject(new Error("Timeout " + method)), 60000);
    ws.onmessage = ({ data }) => {
      const msg = JSON.parse(data);
      if (msg.id !== id) return;
      clearTimeout(timer);
      const err = msg.error ?? msg.result.exceptionDetails;
      if (err) reject(new Error(JSON.stringify(err)));
      else resolve(msg.result.result?.value);
    };
    ws.send(JSON.stringify({ id, method, params }));
  });
  const run = expression => send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 760, deviceScaleFactor: 1, mobile: false });
  await run("document.body.innerHTML = '<div id=root></div>'");
  await run("document.head.appendChild(document.createElement('style')).textContent = " + JSON.stringify(css) + "; void 0");
  await run("(" + transport + ")()");
  await run(readFileSync("public/boot.js", "utf8"));
  await run("(()=>{" + js + "\n})()");
  await delay(1000);
  await run("(" + function open() {
    const i = document.querySelector(".quick input");
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(i, "test@fixture");
    i.dispatchEvent(new Event("input", { bubbles: true }));
    return Promise.resolve().then(() => document.querySelector(".quick").requestSubmit());
  } + ")()");
  const cpu = () => cpus().reduce(([i, t], { times }) =>
    [i + times.idle, t + Object.values(times).reduce((a, b) => a + b)], [0, 0]);
  for (const mode of ["active", "hidden", "both", "alternate", "split"]) {
    if (mode === "active" || mode === "split") {
      await delay(350);
      const key = mode === "split" ? "E" : "D";
      await run("document.querySelector('[title*=\"Ctrl+Shift+" + key + "\"]').click()");
    }
    await delay(500);
    const [idle, total] = cpu();
    const result = await run("(" + benchmark + ")('" + mode + "')");
    const [i, t] = cpu();
    console.log(JSON.stringify({ ...result, system: Math.round(100 * (1 - (i - idle) / (t - total))) }));
  }
  await send("Browser.close");
} finally {
  ws?.close();
  await Promise.race([ended, delay(1500)]);
  if (browser.exitCode === null) browser.kill();
  await ended;
  rmSync(dir, { recursive: true, force: true, maxRetries: 8, retryDelay: 250 });
}
