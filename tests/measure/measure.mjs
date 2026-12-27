// Runs the real tac.exe and measures it: start, memory and CPU at rest, ten tabs, a flood of output, transfers.
//
//   node tests/measure/measure.mjs --exe v1.4.2=C:\a\tac.exe --exe new=C:\b\tac.exe --rounds 5 --out measure.json
//
// The versions take turns, so that a busy moment of the machine does not hit only one of them. The first round is not
// counted: nothing is in the cache then. A difference that is smaller than the spread between the rounds is not one.
// Only on a machine that GitHub throws away: it starts windows, and the server is the one of tests/score/wsl.ps1.
import { execFileSync, spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";

if (!process.env.GITHUB_ACTIONS) throw new Error("Only on a machine of GitHub Actions.");
const args = process.argv.slice(2);
const all = (name) => args.flatMap((a, i) => (a === name ? [args[i + 1]] : []));
const versions = all("--exe").map((x) => ({ label: x.slice(0, x.indexOf("=")), exe: path.resolve(x.slice(x.indexOf("=") + 1)), runs: [] }));
const rounds = Number(all("--rounds")[0] ?? 5);
const WORK = "C:\\tac-measure";
const HOME = "/home/tacuser/measure";
const MB = 1024 * 1024;
const PORT = 9333;

const names = {
  start: "켜서 첫 화면까지 (ms)",
  idleMemory: "쉴 때 메모리, WebView2까지 (MB)",
  idleCpu: "쉴 때 CPU (한 코어의 %)",
  tabsMemory: "연결한 탭 10개일 때 메모리 (MB)",
  output: "100MB 출력이 끝까지 그려지는 시간 (초)",
  bigUp: "1GB 하나 올리기 (초)",
  bigDown: "1GB 하나 내려받기 (초)",
  manyUp: "작은 파일 5,000개 올리기 (초)",
  manyDown: "작은 파일 5,000개 내려받기 (초)",
  farUp: "20ms 떨어진 서버에 작은 파일 300개 올리기 (초)",
  farDown: "20ms 떨어진 서버에서 작은 파일 300개 내려받기 (초)",
  size: "tac.exe 크기 (MB)",
};

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// `--exec`: with `--` another shell works through the script first, and replaces every $
const server = (script) => execFileSync("wsl", ["-d", "score", "-u", "tacuser", "--exec", "bash", "-c", script], { encoding: "utf8" });
async function until(what, cond, seconds = 60) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(50)) {
    const v = await cond();
    if (v) return v;
  }
  throw new Error(`timeout: ${what}`);
}

/** TAC and all the processes it started: [bytes that belong to it alone, CPU time in ms, when it was created] */
function processes(pid) {
  const list = JSON.parse(
    execFileSync("powershell", ["-NoProfile", "-Command", "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,PrivatePageCount,KernelModeTime,UserModeTime,@{n='Born';e={([DateTimeOffset]$_.CreationDate).ToUnixTimeMilliseconds()}} | ConvertTo-Json -Compress"], { encoding: "utf8", maxBuffer: 64 * MB }),
  );
  const mine = new Set([pid]);
  for (let n = 0; n !== mine.size; ) {
    n = mine.size;
    list.forEach((p) => mine.has(p.ParentProcessId) && mine.add(p.ProcessId));
  }
  const own = list.filter((p) => mine.has(p.ProcessId));
  if (own.length < 3) throw new Error("the processes of WebView2 were not found");
  const sum = (f) => own.reduce((a, p) => a + f(p), 0);
  return { memory: sum((p) => p.PrivatePageCount) / MB, cpu: sum((p) => p.KernelModeTime + p.UserModeTime) / 1e4, born: list.find((p) => p.ProcessId === pid).Born };
}

/** The page inside the window, over the debugging port of WebView2. */
async function page(port) {
  let seen = "";
  const target = await until("the window", async () => {
    const list = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json(), (e) => ((seen = String(e.cause ?? e)), []));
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

const invoke = (p, cmd, a) => p.run((cmd, a) => window.__TAURI_INTERNALS__.invoke(cmd, a), cmd, a);

/** The same server, but far away: everything arrives 10 ms later, in both directions. */
const far = net.createServer((here) => {
  const there = net.connect(2222, "127.0.0.1");
  for (const [a, b] of [[here, there], [there, here]]) {
    a.setNoDelay(true);
    a.on("data", (d) => setTimeout(() => b.destroyed || b.write(d), 10));
    a.on("error", () => b.destroy());
    a.on("close", () => setTimeout(() => b.end(), 20));
  }
});
await new Promise((ok) => far.listen(0, "127.0.0.1", ok));

const openSftp = (p, sftpId, port) =>
  p.run(
    async (sftpId, port) => {
      const I = window.__TAURI_INTERNALS__;
      // the key of the server is known by its port: the far one is new
      const onEvent = `__CHANNEL__:${I.transformCallback((m) => m.message?.type === "hostKey" && I.invoke("hostkey_answer", { requestId: m.message.requestId, accept: true }))}`;
      await I.invoke("sftp_open", { sftpId, req: { host: "127.0.0.1", port, username: "tacuser", auth: "password", password: "Tac!test123" }, startPath: null, onEvent });
    },
    sftpId,
    port,
  );

async function transfer(p, direction, src, dest, sftpId = "m") {
  return p.run(
    async (direction, src, destDir, sftpId) => {
      const I = window.__TAURI_INTERNALS__;
      const onEvent = `__CHANNEL__:${I.transformCallback(() => {})}`;
      const t = performance.now();
      await I.invoke("sftp_transfer", { sftpId, transferId: crypto.randomUUID(), direction, items: [{ src, destDir, overwrite: false }], onEvent });
      return (performance.now() - t) / 1000;
    },
    direction,
    src,
    dest,
    sftpId,
  );
}

function hashTree(dir) {
  const h = createHash("sha256");
  let n = 0;
  const walk = (d, rel) => {
    for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
      const [p, r] = [path.join(d, e.name), `${rel}/${e.name}`];
      if (e.isDirectory()) walk(p, r);
      else {
        n++;
        h.update(r + "\0");
        const f = fs.openSync(p);
        const buf = Buffer.alloc(8 * MB);
        for (let k; (k = fs.readSync(f, buf)); ) h.update(buf.subarray(0, k));
        fs.closeSync(f);
      }
    }
  };
  walk(dir, "");
  return `${n} ${h.digest("hex")}`;
}

function prepare() {
  fs.rmSync(WORK, { recursive: true, force: true });
  fs.mkdirSync(path.join(WORK, "src", "big"), { recursive: true });
  const f = fs.openSync(path.join(WORK, "src", "big", "1g.bin"), "w");
  for (let i = 0; i < 128; i++) fs.writeSync(f, randomBytes(8 * MB));
  fs.closeSync(f);
  for (let d = 0; d < 50; d++) {
    const dir = path.join(WORK, "src", "many", `d${d}`);
    fs.mkdirSync(dir, { recursive: true });
    for (let i = 0; i < 100; i++) fs.writeFileSync(path.join(dir, `f${i}.txt`), randomBytes(1024 + ((d * 100 + i) * 37) % 7168));
  }
  fs.mkdirSync(path.join(WORK, "src", "far"));
  for (let i = 0; i < 300; i++) fs.writeFileSync(path.join(WORK, "src", "far", `f${i}.txt`), randomBytes(1024 + (i * 37) % 7168));
  // The server's shell measures the output by itself: it asks the terminal where the cursor is, and the answer only
  // comes when everything before the question has been worked through.
  server(`mkdir -p ${HOME} && cd ${HOME} && seq -f '%.0f the quick brown fox jumps over the lazy dog 다람쥐' 1 2000000 | head -c 104857600 >flood.txt
cat >flood.sh <<'END'
cd ${HOME}; stty -echo
s=$(date +%s%N); cat flood.txt; printf '\\n\\033[6n'; read -rsd R -t 600 answer && e=$(date +%s%N) && echo $((e - s)) >took.new && mv took.new took
stty echo
END`);
}

async function round(v) {
  const dir = path.join(WORK, "app");
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 });
  fs.mkdirSync(dir, { recursive: true });
  fs.copyFileSync(v.exe, path.join(dir, "tac.exe"));
  fs.writeFileSync(path.join(dir, "portable.flag"), "");
  const app = spawn(path.join(dir, "tac.exe"), { stdio: "ignore" });
  const r = { size: fs.statSync(v.exe).size / MB };
  try {
    const p = await page(PORT);
    const painted = await until("the first picture", () => p.run(() => {
      const e = performance.getEntriesByName("first-contentful-paint")[0];
      return e && document.querySelector("#root")?.childElementCount ? performance.timeOrigin + e.startTime : 0;
    }));
    await sleep(12_000);
    const a = processes(app.pid);
    r.start = painted - a.born;
    r.idleMemory = a.memory;
    const t = Date.now();
    await sleep(15_000);
    r.idleCpu = ((processes(app.pid).cpu - a.cpu) / (Date.now() - t)) * 100;

    await invoke(p, "session_save", { input: { id: null, name: "measure", host: "127.0.0.1", port: 2222, username: "tacuser", auth: "password", keyPath: null, group: "", description: "", encoding: "", password: "Tac!test123", passphrase: null } });
    await p.run(() => void location.reload());
    await sleep(2000);
    for (let i = 1; i <= 10; i++) {
      await until("the session in the list", () => p.run(() => [...document.querySelectorAll("*")].some((e) => !e.childElementCount && e.textContent === "measure")));
      await p.run(() => {
        const e = [...document.querySelectorAll("*")].find((e) => !e.childElementCount && e.textContent === "measure" && !e.closest(".tabbar"));
        e.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
      });
      await until(`tab ${i}`, () => p.run((i) => {
        [...document.querySelectorAll("button.primary")].find((b) => b.textContent === "신뢰하고 연결" && !b.disabled)?.click();
        return document.querySelectorAll(".tabbar .tab-title").length >= i && document.querySelector(".statusbar")?.textContent.includes("연결됨");
      }, i));
      await sleep(300);
    }
    await sleep(10_000);
    r.tabsMemory = processes(app.pid).memory;

    server(`rm -f ${HOME}/took`);
    await p.run(() => [...document.querySelectorAll("textarea.xterm-helper-textarea")].find((e) => e.closest(".tab-body")?.style.display === "flex").focus());
    await p.send("Input.insertText", { text: `bash ${HOME}/flood.sh` });
    await p.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: "\r" });
    await p.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
    r.output = Number(await until("the end of the output", async () => (await sleep(1000), server(`cat ${HOME}/took 2>/dev/null; true`).trim()), 600)) / 1e9;

    await openSftp(p, "m", 2222);
    await openSftp(p, "far", far.address().port);
    const down = path.join(WORK, "down");
    fs.rmSync(down, { recursive: true, force: true });
    fs.mkdirSync(down);
    server(`rm -rf ${HOME}/up && mkdir ${HOME}/up`);
    for (const [what, up, back] of [["big", "bigUp", "bigDown"], ["many", "manyUp", "manyDown"], ["far", "farUp", "farDown"]]) {
      const id = what === "far" ? "far" : "m";
      r[up] = await transfer(p, "upload", path.join(WORK, "src", what), `${HOME}/up`, id);
      r[back] = await transfer(p, "download", `${HOME}/up/${what}`, down, id);
      const [sent, got] = [hashTree(path.join(WORK, "src", what)), hashTree(path.join(down, what))];
      if (sent !== got) throw new Error(`${v.label}: ${what} came back as something else: ${sent} / ${got}`);
    }
    p.close();
  } finally {
    try {
      execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" });
    } catch {
      /* gone already */
    }
    await sleep(2000);
  }
  if (r.output < 0.1) throw new Error("100 MB cannot be drawn that fast: this was not measured");
  for (const k of Object.keys(names)) if (!(r[k] >= 0)) throw new Error(`${v.label}: ${k} was not measured`);
  return r;
}

// The environment variable for this is ignored in a program that runs as an administrator, as everything does here.
execFileSync("reg", ["add", "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments", "/v", "tac.exe", "/t", "REG_SZ", "/d", `--remote-debugging-port=${PORT}`, "/f"]);
prepare();
for (let i = 0; i <= rounds; i++) {
  for (const v of i % 2 ? versions : [...versions].reverse()) {
    const r = await round(v);
    console.log(i ? `round ${i}` : "not counted", v.label, JSON.stringify(Object.fromEntries(Object.entries(r).map(([k, x]) => [k, Math.round(x * 100) / 100]))));
    if (i) v.runs.push(r);
  }
}

const median = (v) => ((v = [...v].sort((a, b) => a - b)), (v[(v.length - 1) >> 1] + v[v.length >> 1]) / 2);
const digits = (x) => (x >= 100 ? x.toFixed(0) : x.toFixed(2));
const result = { date: new Date().toISOString().slice(0, 10), where: `GitHub windows-latest, ${process.env.NUMBER_OF_PROCESSORS} CPUs`, rounds, versions: versions.map((v) => ({ label: v.label, runs: v.runs })) };
const rows = [`| 무엇 | ${versions.map((v) => v.label).join(" | ")} | 차이 |`, `|---|${versions.map(() => "---|").join("")}---|`];
for (const [k, name] of Object.entries(names)) {
  const cells = versions.map((v) => v.runs.map((r) => r[k]));
  const [a, b] = [cells[0], cells.at(-1)];
  // only if no round of one version was as good as a round of the other
  const apart = Math.max(...b) < Math.min(...a) || Math.min(...b) > Math.max(...a);
  const change = median(a) ? ((median(b) / median(a) - 1) * 100).toFixed(0) : 0;
  rows.push(`| ${name} | ${cells.map((c) => `${digits(median(c))} (${digits(Math.min(...c))}~${digits(Math.max(...c))})`).join(" | ")} | ${apart ? `${change > 0 ? "+" : ""}${change}%` : "오차 안"} |`);
}
console.log(rows.join("\n"));
fs.writeFileSync(all("--out")[0] ?? "measure.json", JSON.stringify(result, null, 1));
if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, rows.join("\n") + "\n");
process.exit(0);
