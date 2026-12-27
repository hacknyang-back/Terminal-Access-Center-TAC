// Talks to the page inside the window of the real tac.exe, over the debugging port of WebView2. Only on a machine that
// GitHub throws away: it changes a policy of the whole machine.
import { execFileSync } from "node:child_process";

if (!process.env.GITHUB_ACTIONS) throw new Error("Only on a machine of GitHub Actions.");
const PORT = 9333;

/** The environment variable for this is ignored in a program that runs as an administrator, as everything does here. */
export const openWindow = () =>
  execFileSync("reg", ["add", "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments", "/v", "tac.exe", "/t", "REG_SZ", "/d", `--remote-debugging-port=${PORT}`, "/f"]);

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export async function until(what, cond, seconds = 60) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(50)) {
    const v = await cond();
    if (v) return v;
  }
  throw new Error(`timeout: ${what}`);
}

/** The page inside the window, over the debugging port of WebView2. */
export async function page() {
  let seen = "";
  const target = await until("the window", async () => {
    const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json(), (e) => ((seen = String(e.cause ?? e)), []));
    if (list.length) seen = JSON.stringify(list);
    return list.find((t) => t.type === "page" && t.url.includes("tauri.localhost"));
  }).catch((e) => {
    const what = "Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'tac|webview' } | ForEach-Object { $_.CommandLine }";
    throw new Error(`${e.message}\n${seen}\n${execFileSync("powershell", ["-NoProfile", "-Command", what], { encoding: "utf8" })}`);
  });
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((ok, no) => Object.assign(ws, { onopen: ok, onerror: no }));
  const open = new Map();
  let n = 0;
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    const o = open.get(d.id);
    if (!o) return;
    open.delete(d.id);
    d.error ? o.no(new Error(d.error.message)) : o.ok(d.result);
  };
  const send = (method, params = {}) => new Promise((ok, no) => (open.set(++n, { ok, no }), ws.send(JSON.stringify({ id: n, method, params }))));
  const run = async (f, ...a) => {
    const r = await send("Runtime.evaluate", { expression: `(${f})(...${JSON.stringify(a)})`, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails.exception?.value ?? r.exceptionDetails.exception?.description ?? r.exceptionDetails));
    return r.result.value;
  };
  return { send, run, close: () => ws.close() };
}

export const invoke = (p, cmd, a) => p.run((cmd, a) => window.__TAURI_INTERNALS__.invoke(cmd, a), cmd, a);
