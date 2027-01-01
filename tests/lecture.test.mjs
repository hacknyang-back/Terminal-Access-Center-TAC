import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { act, click, core, createElement as h, load, press, render, stop, tick } from "./harness.mjs";

const { App } = await load("App.tsx");
const { DialogHost } = await load("Dialogs.tsx");
const { getPane, PaneController } = await load("terminal.ts");
const { ui } = await load("ui.ts");
const { getSettings, holdSavedFont, updateSettings } = await load("settings.ts");
after(stop);
beforeEach(() => {
  core.calls.length = 0;
  core.handlers = {};
});

const calls = (cmd) => core.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const byText = (host, sel, text) => [...host.querySelectorAll(sel)].find((e) => e.textContent.includes(text));
const settle = (ms = 5) => act(() => tick(ms));
const session = (id) => ({ id, name: id, host: `10.0.0.${id.length}`, port: 22, username: "u", auth: "password", group: "", description: "", hasPassword: false, hasPassphrase: false });
const info = { version: "1.7.1", portable: false, secretsSupported: true, platform: "windows", home: "/home/me" };
const key = (init) => act(async () => document.body.dispatchEvent(new window.KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init })));
const lectureKey = () => key({ code: "KeyM", key: "M", ctrlKey: true, shiftKey: true });

const app = async (saved = { fontSize: 14 }) => {
  core.handlers = {
    app_info: () => info,
    settings_get: ({ key: k }) => (k === "ui" ? JSON.stringify(saved) : null),
    settings_set: () => {},
    sessions_list: () => ({ sessions: [session("a"), session("bb")], groups: [] }),
    ssh_open: ({ req }) => ({ host: req.host, port: 22, username: "u" }),
    ssh_resize: () => {},
    local_list: () => [],
  };
  updateSettings({ fontSize: saved.fontSize ?? 14 });
  core.calls.length = 0;
  const v = await render(h("div", null, h(App), h(DialogHost)));
  await settle(40);
  await click(byText(v.host, ".tree-row.session", "a"), "dblclick");
  await settle(60);
  return v;
};
const chrome = (v) => ({
  toolbar: !!v.host.querySelector(".toolbar"),
  sidebar: !!v.host.querySelector(".sidebar"),
  tabbar: !!v.host.querySelector(".tabbar"),
  status: !!v.host.querySelector(".statusbar"),
  terminals: v.host.querySelectorAll(".xterm-host").length,
});
const saved = () => calls("settings_set").filter((c) => c.key === "ui").map((c) => JSON.parse(c.value));

test("on: only the terminal is left, full screen, bigger letters. off: everything is as it was", async () => {
  const v = await app();
  const before = chrome(v);
  assert.deepEqual([before.toolbar, before.sidebar, before.tabbar, before.status], [true, true, true, true]);
  assert.equal(before.terminals, 1);
  await click(v.host.querySelector('[aria-label="강의 모드"]'));
  await settle(80);
  assert.deepEqual(chrome(v), { toolbar: false, sidebar: false, tabbar: false, status: false, terminals: 1 });
  assert.deepEqual(calls("plugin:window|set_fullscreen"), [{ label: "main", value: true }]);
  assert.equal(getSettings().fontSize, 21, "14 -> 21");
  assert.match(v.host.querySelector(".lecture-hint").textContent, /Ctrl\+Shift\+M/);
  await lectureKey();
  await settle(80);
  assert.deepEqual(chrome(v), before);
  assert.equal(getSettings().fontSize, 14, "the letters are as big as before");
  assert.equal(getSettings().sidebarVisible, true, "the saved view did not change");
  assert.deepEqual(calls("plugin:window|set_fullscreen").map((c) => c.value), [true, false]);
  assert.equal(v.host.querySelector(".lecture-hint"), null);
  await v.unmount();
});

test("the connection is not touched, and Esc does not turn it off", async () => {
  const v = await app();
  const opened = calls("ssh_open").length;
  await lectureKey();
  await settle(60);
  await press("Escape");
  await key({ key: "Escape", code: "Escape" });
  await settle(30);
  assert.equal(v.host.querySelector(".toolbar"), null, "still on");
  await lectureKey();
  await settle(60);
  assert.equal(calls("ssh_open").length, opened, "no new connection");
  for (const c of ["ssh_close", "ssh_write"]) assert.equal(calls(c).length, 0, `${c} was called by the mode`);
  await v.unmount();
});

test("what is written to disk keeps the old letter size, so a restart is normal; the mode itself is never saved", async () => {
  const v = await app({ fontSize: 16 });
  await lectureKey();
  await settle(400);
  assert.equal(getSettings().fontSize, 24);
  assert.ok(saved().length > 0);
  assert.deepEqual([...new Set(saved().map((s) => s.fontSize))], [16], "24 never reached the disk");
  assert.ok(saved().every((s) => !("lecture" in s)));
  await v.unmount();
  // closing TAC in this mode, then opening it: normal view
  holdSavedFont(null);
  const w = await app({ fontSize: 16 });
  assert.deepEqual(chrome(w), { toolbar: true, sidebar: true, tabbar: true, status: true, terminals: 1 });
  assert.equal(getSettings().fontSize, 16);
  assert.equal(w.host.querySelector(".lecture-hint"), null);
  await w.unmount();
});

test("a split stays as it was; the window's new size reaches the server for every pane", async () => {
  const v = await app();
  await key({ code: "KeyE", key: "E", ctrlKey: true, shiftKey: true });
  await settle(80);
  const panes = () => [...v.host.querySelectorAll(".xterm-host")].length;
  assert.equal(panes(), 2);
  const headsBefore = v.host.querySelectorAll(".pane-head").length;
  await lectureKey();
  await settle(80);
  assert.equal(panes(), 2, "the split is the same");
  assert.equal(v.host.querySelectorAll(".pane-head").length, headsBefore, "the panes keep their heads (name, status)");
  // the terminal gets a new size (the window changed): every connected pane tells the core
  const ids = [...core.calls.filter((c) => c[0] === "ssh_open").map((c) => c[1].paneId)];
  assert.equal(ids.length, 2);
  core.calls.length = 0;
  for (const id of ids) getPane(id).term.resizeTo(150, 45);
  await settle(120);
  assert.deepEqual(calls("ssh_resize").map((r) => [r.paneId, r.cols, r.rows]).sort(), ids.map((id) => [id, 150, 45]).sort());
  await lectureKey();
  await settle(60);
  assert.equal(panes(), 2);
  await v.unmount();
});

test("a layout change makes the terminal fit itself again (that is what sends the new size)", async () => {
  const v = await app();
  let refits = 0;
  const was = PaneController.prototype.refit;
  PaneController.prototype.refit = function () {
    refits++;
    return was.call(this);
  };
  try {
    await lectureKey();
    await settle(80);
    assert.ok(refits > 0, "the bigger letters refit");
    const n = refits;
    await lectureKey();
    await settle(80);
    assert.ok(refits > n);
  } finally {
    PaneController.prototype.refit = was;
  }
  await v.unmount();
});

test("a lost connection shows in this mode; a host-key warning still appears on top", async () => {
  const v = await app();
  await lectureKey();
  await settle(60);
  assert.equal(v.host.querySelector(".lecture-alert"), null, "connected: no alert");
  const id = calls("ssh_open")[0].paneId;
  const p = getPane(id);
  await act(async () => p.disconnect());
  await settle(30);
  assert.match(v.host.querySelector(".lecture-alert")?.textContent ?? "", /끊겼습니다/);
  await act(async () => void ui.askHostKey({ type: "hostKey", requestId: "r", status: "changed", host: "h", port: 22, algorithm: "ssh-ed25519", fingerprint: "SHA256:new", oldFingerprint: "SHA256:old" }));
  assert.match(v.host.querySelector(".modal")?.textContent ?? "", /SHA256:old/);
  await press("Escape");
  await lectureKey();
  await settle(40);
  await v.unmount();
});

test("a key held down switches the mode once, not back and forth", async () => {
  const v = await app();
  await lectureKey();
  await key({ code: "KeyM", key: "M", ctrlKey: true, shiftKey: true, repeat: true });
  await key({ code: "KeyM", key: "M", ctrlKey: true, shiftKey: true, repeat: true });
  await settle(40);
  assert.equal(v.host.querySelector(".toolbar"), null, "still on");
  assert.deepEqual(calls("plugin:window|set_fullscreen").map((c) => c.value), [true]);
  await lectureKey();
  await settle(40);
  await v.unmount();
});

test("a pane that was never connected is not shown as a lost connection", async () => {
  const v = await app();
  await key({ code: "KeyE", key: "E", ctrlKey: true, shiftKey: true });
  await settle(60);
  await lectureKey();
  await settle(40);
  const [a, b] = calls("ssh_open").map((c) => getPane(c.paneId));
  assert.equal(v.host.querySelector(".lecture-alert"), null);
  await act(async () => a.disconnect());
  await settle(30);
  assert.match(v.host.querySelector(".lecture-alert")?.textContent ?? "", /일부 창/);
  await act(async () => b.disconnect());
  await settle(30);
  assert.match(v.host.querySelector(".lecture-alert")?.textContent ?? "", /^연결이 끊겼습니다/);
  await lectureKey();
  await settle(40);
  await v.unmount();
});

test("it cannot be switched on from a tab that is not a terminal, and says why", async () => {
  const v = await app();
  await click(v.host.querySelector(".tab-new"));
  await settle(30);
  await lectureKey();
  await settle(30);
  assert.ok(v.host.querySelector(".toolbar"), "stayed normal");
  assert.equal(calls("plugin:window|set_fullscreen").length, 0);
  await v.unmount();
});

test("the key is Ctrl+Shift+M only: no bare key and no Esc, so vim, nano, htop and tmux keep theirs", () => {
  const src = (n) => import("node:fs").then((fs) => fs.readFileSync(new URL("../src/" + n, import.meta.url), "utf8"));
  return Promise.all([src("App.tsx"), src("terminal.ts")]).then(([app, term]) => {
    const sw = app.slice(app.indexOf("switch (e.code)"), app.indexOf("return false;", app.indexOf("switch (e.code)")));
    assert.match(sw, /case "KeyM":[^\n]*\n\s+if \(!e\.repeat\) toggleLecture\(\)/);
    assert.doesNotMatch(app, /toggleLecture[^\n]*Escape|Escape[^\n]*toggleLecture/);
    assert.doesNotMatch(term, /lecture/i);
    assert.doesNotMatch(app, /"F11"|"F1"/);
  });
});
