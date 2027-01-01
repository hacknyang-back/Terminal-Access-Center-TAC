// Installs, updates and removes TAC on a Windows that nobody needs afterwards, and looks at what is there each time.
//
//   node tests/install.mjs --old before\setup.exe --new new\setup.exe --version 1.7.1
//
// `--added`: the files that this version installs and the old one did not. Nothing else may be new, and nothing missing.
// The old version saves the sessions, as it did on the PCs of people who used it. The new one has to find all of them
// and log in with the saved password. The server is the one of tests/score/wsl.ps1.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { invoke, openWindow, page, sleep, until } from "./window.mjs";

const arg = (name) => process.argv[process.argv.indexOf(name) + 1];
const [older, newer, version] = [path.resolve(arg("--old")), path.resolve(arg("--new")), arg("--version")];
const added = process.argv.includes("--added") ? arg("--added").split(",") : [];
const APP = path.join(process.env.LOCALAPPDATA, "HackNyang TAC");
const DATA = path.join(process.env.APPDATA, "HackNyang", "TAC");
const KEY = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\HackNyang TAC";
const PASSWORD = "Tac!test123";

const files = (dir) => (fs.existsSync(dir) ? fs.readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => path.relative(dir, path.join(e.parentPath, e.name))).sort() : []);
const registered = () => {
  try {
    return /DisplayVersion\s+REG_SZ\s+(\S+)/.exec(execFileSync("reg", ["query", KEY, "/v", "DisplayVersion"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }))?.[1];
  } catch {
    return undefined;
  }
};
const shortcuts = () => [path.join(process.env.APPDATA, "Microsoft\\Windows\\Start Menu\\Programs"), path.join(process.env.USERPROFILE, "Desktop")].flatMap((d) => files(d).filter((f) => f.includes("HackNyang")));

function install(setup) {
  execFileSync(setup, ["/S"], { timeout: 300_000 });
  const list = files(APP);
  assert.ok(list.includes("tac.exe") && list.includes("uninstall.exe"), `not installed: ${list}`);
  return list;
}

const PINS = path.join(process.env.APPDATA, "Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
/** All shortcuts on the desktop, in the Start menu and on the taskbar, as Windows sees them */
const icons = () =>
  execFileSync("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(import.meta.dirname, "icons.ps1"), "-Out", "pictures\\icons"], { encoding: "utf8" }).trim().split(/\r?\n/).map((l) => JSON.parse(l));
/** The shortcuts to our tac.exe have its new icon, and nothing else about them changed */
function newIcons(now, was) {
  const ours = now.filter((l) => l.target === path.join(APP, "tac.exe") && l.what !== "pinned own icon");
  for (const l of ours) assert.equal(l.icon, `${path.join(APP, "tac-2.ico")},0`, l.what);
  if (was) assert.deepEqual(now.map(({ what, target, arguments: a, appId }) => [what, target, a, appId]), was.map(({ what, target, arguments: a, appId }) => [what, target, a, appId]));
  return ours.map((l) => l.what);
}

async function uninstall() {
  execFileSync(path.join(APP, "uninstall.exe"), ["/S"]);
  await until("the end of the uninstaller", () => !fs.existsSync(APP) && !registered(), 120);
  assert.deepEqual(shortcuts(), [], "shortcuts that lead nowhere");
}

/** Starts the installed TAC, lets `work` use its page, and ends it as the user would. */
async function withApp(work) {
  const app = spawn(path.join(APP, "tac.exe"), { stdio: "ignore" });
  const ended = new Promise((ok) => app.on("exit", ok));
  try {
    const p = await page();
    await until("the first picture", () => p.run(() => !!document.querySelector("#root")?.childElementCount));
    const result = await work(p);
    p.close();
    execFileSync("taskkill", ["/PID", String(app.pid)], { stdio: "ignore" }); // like the X of the window
    await Promise.race([ended, sleep(15_000).then(() => Promise.reject(new Error("the window does not close")))]);
    return result;
  } finally {
    if (app.exitCode === null) execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" });
    await sleep(1500);
  }
}

const session = (name, more) => ({ id: null, name, host: "127.0.0.1", port: 2222, username: "tacuser", auth: "password", keyPath: null, group: "", description: "", encoding: "", password: null, passphrase: null, ...more });
const list = async (p) => (await invoke(p, "sessions_list")).sessions.map(({ id, ...s }) => s).sort((a, b) => (a.name < b.name ? -1 : 1));

/** Logs in with what is saved. `trusted`: the host key is known already, so nobody may ask. */
const login = (p, name, trusted) =>
  p.run(
    async (name, trusted) => {
      const I = window.__TAURI_INTERNALS__;
      const { id } = (await I.invoke("sessions_list")).sessions.find((s) => s.name === name);
      const asked = [];
      const onEvent = `__CHANNEL__:${I.transformCallback((m) => {
        if (m.message?.type !== "hostKey") return;
        asked.push(m.message.status);
        I.invoke("hostkey_answer", { requestId: m.message.requestId, accept: !trusted });
      })}`;
      const r = await I.invoke("sftp_open", { sftpId: "t", req: { sessionId: id }, startPath: null, onEvent });
      const names = await I.invoke("sftp_list", { sftpId: "t", path: "/etc" });
      await I.invoke("sftp_close", { sftpId: "t" });
      return { asked, warning: r.warning ?? null, found: names.some((n) => n.name === "passwd") };
    },
    name,
    trusted,
  );
/** Nothing that TAC keeps may hold the password as it is, in none of the ways to write it down. */
function nobodyReadsThePassword() {
  const kept = files(DATA).filter((f) => !f.startsWith("webview"));
  assert.ok(kept.some((f) => f.endsWith(".db")), `no database in ${DATA}: ${kept}`);
  for (const f of kept) {
    const b = fs.readFileSync(path.join(DATA, f));
    for (const e of ["utf8", "utf16le"]) assert.ok(!b.includes(Buffer.from(PASSWORD, e)), `the password is in ${f}`);
  }
}

openWindow();
console.log("1. a new PC");
assert.deepEqual([files(APP), registered()], [[], undefined], "this PC is not new");
const fresh = install(newer);
assert.equal(registered(), version);
assert.deepEqual(newIcons(icons()), ["start", "desktop"]);
await withApp(async (p) => assert.deepEqual(await list(p), []));
await uninstall();
fs.rmSync(DATA, { recursive: true, force: true });

console.log("2. an update from the last version");
const before = install(older);
const kept = await withApp(async (p) => {
  await invoke(p, "session_save", { input: session("비밀번호 저장", { group: "운영/서울", password: PASSWORD, description: "설명 🐱" }) });
  await invoke(p, "session_save", { input: session("키", { auth: "key", keyPath: "C:\\keys\\id", passphrase: "keypass123", encoding: "euc-kr", port: 2200 }) });
  for (let i = 0; i < 30; i++) await invoke(p, "session_save", { input: session(`서버 ${i}`, { host: `10.0.0.${i}`, group: i % 2 ? "" : "연습" }) });
  await invoke(p, "settings_set", { key: "test.kept", value: "그대로" });
  assert.deepEqual(await login(p, "비밀번호 저장", false), { asked: ["new"], warning: null, found: true });
  return list(p);
});
assert.equal(kept.length, 32);
// what people may have on the taskbar: TAC under another name and with arguments, and something that is not ours
const link = (name, target, args, icon = "") =>
  execFileSync("powershell", ["-NoProfile", "-Command", `$l = (New-Object -ComObject WScript.Shell).CreateShortcut('${path.join(PINS, name)}'); $l.TargetPath = '${target}'; $l.Arguments = '${args}'; if ('${icon}') { $l.IconLocation = '${icon}' }; $l.Save()`]);
fs.mkdirSync(PINS, { recursive: true });
fs.copyFileSync(path.join(process.env.APPDATA, "Microsoft\\Windows\\Start Menu\\Programs\\HackNyang TAC.lnk"), path.join(PINS, "HackNyang TAC.lnk"));
link("my servers.lnk", path.join(APP, "tac.exe"), "--mine 1");
link("own icon.lnk", path.join(APP, "tac.exe"), "", "C:\\Windows\\explorer.exe,1");
link("tac.lnk", "C:\\Windows\\notepad.exe", "tac.exe");
const foreign = () => files(PINS).filter((f) => !/^(HackNyang TAC|my servers)\.lnk$/.test(f)).map((f) => [f, createHash("sha256").update(fs.readFileSync(path.join(PINS, f))).digest("hex")]);
const [links, others] = [icons(), foreign()];
const after = install(newer);
assert.deepEqual(newIcons(icons(), links), ["start", "desktop", "pinned HackNyang TAC", "pinned my servers"]);
assert.ok(["tac.lnk", "own icon.lnk"].every((n) => others.some(([f]) => f === n)));
assert.deepEqual(foreign(), others, "a shortcut that is not ours, or an icon that the user chose, was changed");
assert.equal(registered(), version);
await withApp(async (p) => {
  assert.deepEqual(await list(p), kept, "the sessions are not what they were");
  assert.equal(await invoke(p, "settings_get", { key: "test.kept" }), "그대로");
  assert.deepEqual(await login(p, "비밀번호 저장", true), { asked: [], warning: null, found: true }, "saved password and host key");
});
nobodyReadsThePassword();

console.log("3. what is installed");
const sha = (f) => createHash("sha256").update(fs.readFileSync(path.join(APP, f))).digest("hex").slice(0, 12);
console.log("v before:", before.join(", "));
console.log("now     :", after.map((f) => `${f} ${fs.statSync(path.join(APP, f)).size} ${sha(f)}`).join(", "));
assert.deepEqual(after, fresh, "an update leaves other files than a new installation");
assert.deepEqual(after, [...before, ...added].sort(), "other files than in the last version and the added ones");

console.log("4. removed, and installed again");
await uninstall();
assert.ok(files(DATA).some((f) => f.endsWith(".db")), "removing the program must not remove the sessions");
for (const f of ["HackNyang TAC.lnk", "my servers.lnk", "own icon.lnk", "tac.lnk"]) fs.rmSync(path.join(PINS, f), { force: true });
// this time with the pages of the installer, as people do it: the last page makes the shortcut on the desktop
const byHand = () => execFileSync("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(import.meta.dirname, "setup-by-hand.ps1"), "-Setup", newer], { stdio: "inherit", timeout: 300_000 });
byHand();
assert.deepEqual(files(APP), after);
assert.deepEqual(newIcons(icons()), ["start", "desktop"]);
await withApp(async (p) => assert.deepEqual(await list(p), kept));
await uninstall();

console.log("5. an update by hand, which removes the old version first");
install(older);
byHand();
assert.equal(registered(), version);
assert.deepEqual(files(APP), after);
assert.deepEqual(newIcons(icons()), ["start", "desktop"]);
await withApp(async (p) => {
  assert.deepEqual(await list(p), kept);
  assert.deepEqual(await login(p, "비밀번호 저장", true), { asked: [], warning: null, found: true });
});
await uninstall();
fs.rmSync(DATA, { recursive: true, force: true }); // new again, for the next old version
console.log("all good");
process.exit(0);
