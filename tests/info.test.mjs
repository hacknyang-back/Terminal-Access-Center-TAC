import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, beforeEach, test } from "node:test";
import { act, click, core, createElement as h, load, press, render, stop, tick } from "./harness.mjs";

const { App } = await load("App.tsx");
const { InfoDialog } = await load("InfoDialog.tsx");
const { DialogHost, ToastHost } = await load("Dialogs.tsx");
const { PaneController } = await load("terminal.ts");
const help = await load("helpText.ts");
after(stop);
beforeEach(() => {
  core.calls.length = 0;
  core.handlers = {};
});

const read = (p) => readFileSync(new URL("../" + p, import.meta.url), "utf8");
const settle = (ms = 5) => act(() => tick(ms));
const byText = (host, sel, text) => [...host.querySelectorAll(sel)].find((e) => e.textContent.includes(text));
const info = { version: JSON.parse(read("package.json")).version, portable: false, secretsSupported: true, platform: "windows", home: "C:/x" };
const session = (id) => ({ id, name: id, host: `10.0.0.${id.length}`, port: 22, username: "u", auth: "password", group: "", description: "", hasPassword: false, hasPassphrase: false });

// ---------------------------------------------------------------- what it says is true

test("the 'what changed' text is for the version being built", () => {
  const v = JSON.parse(read("package.json")).version;
  assert.equal(help.WHATS_NEW.version, v);
  assert.equal(JSON.parse(read("src-tauri/tauri.conf.json")).version, v);
  assert.match(read("src-tauri/Cargo.toml"), new RegExp(`^version = "${v.replace(/\./g, "\\.")}"`, "m"));
});

test("the number of fixed weaknesses is the number in the public record", () => {
  const nums = [...read("docs/SECURITY_LESSONS.md").matchAll(/^\| (\d+) \|/gm)].map((m) => Number(m[1]));
  assert.equal(new Set(nums).size, Math.max(...nums), "the numbers run 1..N without a gap or a repeat");
  assert.equal(help.FIXED_WEAKNESSES, Math.max(...nums));
  assert.ok(help.TRUST.some((f) => f.body.includes(`${help.FIXED_WEAKNESSES}개`) && f.body.includes(help.LESSONS_URL)));
});

test("every address in the text is the repository's own", () => {
  const all = JSON.stringify([help.WHATS_NEW, help.SHORTCUTS, help.FEATURES, help.TRUST, help.REPO_URL]);
  const urls = all.match(/https?:\/\/[^\s"\\)]+/g) ?? [];
  assert.ok(urls.length >= 2);
  for (const u of urls) assert.ok(u.startsWith("https://github.com/hacknyang-back/Terminal-Access-Center-TAC"), u);
  assert.ok(read("docs/SECURITY_LESSONS.md").length > 0 && help.LESSONS_URL.endsWith("/docs/SECURITY_LESSONS.md"));
});

test("the facts about sending and storing match the program's own settings", () => {
  const conf = read("src-tauri/tauri.conf.json");
  assert.match(conf, /connect-src ipc: http:\/\/ipc\.localhost;/, "the page may talk to nothing but the core");
  const cargo = read("src-tauri/Cargo.toml");
  for (const crate of ["reqwest", "hyper", "ureq", "surf", "isahc", "tauri-plugin-updater", "tauri-plugin-http", "tauri-plugin-opener", "tauri-plugin-shell"])
    assert.ok(!cargo.includes(crate), `${crate} would let it reach the internet or run programs`);
  assert.match(conf, /downloadBootstrapper/, "the installer fetches WebView2: the text says so");
  assert.match(read("src-tauri/src/secret.rs"), /DPAPI/);
  const body = help.TRUST.map((f) => f.body).join("\n");
  assert.match(body, /DPAPI/);
  assert.match(body, /코드 서명이 없습니다/);
  assert.match(body, /확인하지 않았습니다/);
});

// ---------------------------------------------------------------- the shortcut list is the code's

test("every shortcut in the code is in the list, and every one in the list is in the code", () => {
  const app = read("src/App.tsx");
  const term = read("src/terminal.ts");
  const sftp = read("src/SftpView.tsx");
  const side = read("src/Sidebar.tsx");
  const listed = help.SHORTCUTS.flatMap((g) => g.rows.map((r) => r.keys)).join(" | ");

  // Ctrl+Shift+letter in handleShortcut (the switch is the only place that has `case "KeyX"`)
  const sw = app.slice(app.indexOf("switch (e.code)"), app.indexOf("return false;", app.indexOf("switch (e.code)")));
  const inApp = [...sw.matchAll(/case "Key([A-Z])"/g)].map((m) => m[1]);
  const inTerm = [...term.slice(term.indexOf("private keyHandler")).matchAll(/e\.ctrlKey && e\.shiftKey && e\.code === "Key([A-Z])"/g)].map((m) => m[1]);
  assert.ok(inApp.length >= 11 && inTerm.length >= 2);
  for (const k of new Set([...inApp, ...inTerm])) assert.match(listed, new RegExp(`Ctrl\\+Shift\\+${k}\\b`), `Ctrl+Shift+${k} is in the code`);
  const listedLetters = [...listed.matchAll(/Ctrl\+Shift\+([A-Z])\b/g)].map((m) => m[1]);
  for (const k of listedLetters) assert.ok(inApp.includes(k) || inTerm.includes(k), `Ctrl+Shift+${k} is listed but not in the code`);

  // the rest: each listed key has the line that handles it
  const proof = [
    [/Ctrl\+Tab/, app, /e\.code === "Tab"/],
    [/Alt\+1/, app, /\^Digit\[1-9\]\$/],
    [/Ctrl\+Insert/, term, /!e\.shiftKey && e\.code === "Insert"/],
    [/Shift\+Insert/, term, /e\.shiftKey && !e\.ctrlKey && e\.code === "Insert"/],
    [/마우스 휠/, term, /"wheel"[\s\S]{0,80}e\.ctrlKey/],
    [/Delete/, sftp, /e\.key === "Delete"/],
    [/F2 \|/, sftp, /e\.key === "F2"/],
    [/F5/, sftp, /e\.key === "F5"/],
    [/Backspace/, sftp, /e\.key === "Backspace"/],
    [/Ctrl\+A/, sftp, /e\.code === "KeyA"/],
    [/Enter/, side, /e\.key === "Enter"\) props\.onConnect/],
    [/F2/, side, /e\.key === "F2"\) props\.onEdit/],
    [/Shift\+Enter/, app, /e\.shiftKey\) pane\.search\.findNext/],
  ];
  for (const [inList, src, code] of proof) {
    assert.match(listed, inList);
    assert.match(src, code, String(code));
  }
  // Ctrl+C stays the remote interrupt: no handler takes a bare Ctrl+C
  assert.doesNotMatch(term, /e\.ctrlKey && !e\.shiftKey && e\.code === "KeyC"/);
  assert.match(term, /Ctrl\+C is ALWAYS the remote interrupt/);
});

test("the text about the cat is what the program does", async () => {
  const said = [...help.WHATS_NEW.items, ...help.FEATURES].join("\n");
  assert.match(said, /도구 줄.*액세스.*설정에서 끌 수 있/);
  assert.match(read("src/SettingsDialog.tsx"), /k="cat" label="도구 줄에서 돌아다니는 액세스 보기"/);
  assert.equal((await load("settings.ts")).defaults.cat, true);
  const transfers = await load("transfers.ts");
  transfers.setRunning("t", 1);
  assert.equal(transfers.catHasToSit("another"), true, "it sits during a transfer in any tab");
  transfers.setRunning("t", 0);
  assert.equal(transfers.catHasToSit("another"), false);
});

test("the info dialog takes no key of its own", () => {
  for (const f of ["src/InfoDialog.tsx", "src/helpText.ts"]) {
    const src = read(f);
    assert.doesNotMatch(src, /keydown|onKeyDown|addEventListener|fetch\(|XMLHttpRequest|WebSocket|<a[ >]|href=|window\.open/, f);
  }
  assert.doesNotMatch(read("src/App.tsx"), /key === "F1"|code === "F1"/, "F1 belongs to htop and mc");
});

// ---------------------------------------------------------------- the dialog

test("four tabs, each with its own text; the address is text with a copy button, not a link", async () => {
  const v = await render(h("div", null, h(InfoDialog, { info, onClose() {} }), h(ToastHost)));
  const tabs = [...v.host.querySelectorAll('[role="tab"]')].map((t) => t.textContent);
  assert.deepEqual(tabs, ["정보", "단축키", "기능", "믿을 수 있는 이유"]);
  const pane = () => v.host.querySelector(".info-pane").textContent;
  assert.equal(v.host.querySelector(".info-pane > div").textContent.trim(), `HackNyang TAC ${info.version}`);
  assert.equal(v.host.querySelector(".info-pane h4").textContent, `이번에 바뀐 점 (v${info.version})`);
  assert.ok(pane().includes(help.REPO_URL));
  assert.equal(v.host.querySelectorAll("a").length, 0, "a link would load that page into this window");
  await click(byText(v.host, "button", "복사"));
  await settle();
  assert.match(v.host.textContent, /주소를 복사했습니다/);
  await click(byText(v.host, '[role="tab"]', "단축키"));
  assert.match(pane(), /Ctrl\+Shift\+T/);
  assert.match(pane(), /Ctrl\+C.*복사가 아닙니다/);
  await click(byText(v.host, '[role="tab"]', "기능"));
  assert.match(pane(), /SFTP/);
  await click(byText(v.host, '[role="tab"]', "믿을 수 있는 이유"));
  for (const head of help.TRUST.map((f) => f.head)) assert.ok(pane().includes(head), head);
  assert.match(pane(), new RegExp(`${help.FIXED_WEAKNESSES}개`));
  await v.unmount();
});

test("nothing is drawn, and nothing is asked of the core, until it is opened", async () => {
  core.handlers = {
    app_info: () => info,
    settings_get: () => null,
    sessions_list: () => ({ sessions: [], groups: [] }),
    local_list: () => [],
  };
  const v = await render(h(App));
  await settle(40);
  assert.equal(v.host.querySelector('[role="tab"]'), null);
  assert.equal(v.host.textContent.includes("믿을 수 있는 이유"), false);
  const before = core.calls.length;
  await click(v.host.querySelector('[aria-label="정보"]'));
  assert.ok(v.host.querySelector('[role="tab"]'));
  assert.equal(core.calls.length, before, "opening it asks the core for nothing");
  await v.unmount();
});

test("Esc closes it and typing goes back to the terminal", async () => {
  core.handlers = {
    app_info: () => info,
    settings_get: () => null,
    sessions_list: () => ({ sessions: [session("a")], groups: [] }),
    ssh_open: ({ req }) => ({ host: req.host, port: 22, username: "u" }),
    local_list: () => [],
  };
  const v = await render(h(App));
  await settle(40);
  await click(v.host.querySelector(".tree-row.session"), "dblclick");
  await settle(40);
  const focused = [];
  const was = PaneController.prototype.focus;
  PaneController.prototype.focus = function () {
    focused.push(this.id);
    return was.call(this);
  };
  try {
    await click(v.host.querySelector('[aria-label="정보"]'));
    assert.ok(v.host.querySelector(".modal"));
    await press("Escape");
    await settle();
    assert.equal(v.host.querySelector(".modal"), null, "closed");
    assert.equal(focused.length, 1, "the terminal got the keyboard back");
    // the close button does the same
    await click(v.host.querySelector('[aria-label="정보"]'));
    await click(byText(v.host, ".modal-foot button", "닫기"));
    assert.equal(v.host.querySelector(".modal"), null);
    assert.equal(focused.length, 2);
  } finally {
    PaneController.prototype.focus = was;
  }
  await v.unmount();
});

test("the white theme can be chosen in settings, and it is applied at once", async () => {
  core.handlers = { app_info: () => info, settings_get: () => null, sessions_list: () => ({ sessions: [], groups: [] }), local_list: () => [], known_hosts_list: () => [], settings_set: () => {} };
  const v = await render(h("div", null, h(App), h(DialogHost)));
  await settle(40);
  await click(v.host.querySelector('[title="설정"]'));
  const btn = byText(v.host, ".seg button", "화이트");
  assert.ok(btn);
  await click(btn);
  assert.equal(document.documentElement.dataset.theme, "white");
  assert.equal(btn.className, "on");
  await v.unmount();
});
