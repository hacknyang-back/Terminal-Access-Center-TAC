import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { core, deferred, load, stop, tick } from "./harness.mjs";

const { PaneController } = await load("terminal.ts");
const { getSettings, updateSettings } = await load("settings.ts");
const ui = await load("ui.ts");
after(stop);
beforeEach(() => {
  core.calls.length = 0;
  core.handlers = { ssh_open: () => ({ host: "h", port: 22, username: "u" }) };
});

let n = 0;
function pane(target = {}) {
  const log = { changes: 0, connected: 0 };
  const hooks = { onShortcut: () => false, onContextMenu() {}, onFocus() {}, onRename() {}, onChange: () => log.changes++, onConnected: () => log.connected++ };
  const p = new PaneController(`p${++n}`, { host: "h", port: 22, username: "u", auth: "password", label: "u@h", ...target }, hooks);
  return { p, log };
}
const calls = (cmd) => core.calls.filter((c) => c[0] === cmd).map((c) => c[1]);

test("keystrokes reach the core in the order they were typed, one call at a time", async () => {
  const { p } = pane();
  await p.connect();
  // the first call is slow: without a queue the later ones would overtake it
  const got = [];
  let open = 0;
  core.handlers.ssh_write = async ({ data }) => {
    assert.equal(++open, 1, "two writes under way at once");
    await tick(got.length === 0 ? 20 : 1);
    got.push(data);
    open--;
  };
  for (const c of "안녕 hello\r") p.term.on.data(c);
  await tick(60);
  assert.equal(got.join(""), "안녕 hello\r");
});

test("a write stuck in a dead connection does not block typing after reconnect", async () => {
  const { p } = pane();
  await p.connect();
  core.handlers.ssh_write = () => new Promise(() => {});
  p.term.on.data("lost");
  p.term.on.data("old input");
  await p.disconnect();
  await p.connect();
  const got = [];
  core.handlers.ssh_write = async ({ data }) => got.push(data);
  p.term.on.data("ls\r");
  await tick(5);
  assert.deepEqual(got, ["ls\r"], "and nothing typed for the old connection is replayed");
});

test("the name typed for a session without a user name is kept for SFTP, duplicate and reconnect", async () => {
  const { p } = pane({ sessionId: "s1", username: "", label: "web" });
  core.handlers.ssh_open = ({ req }) => {
    if (!req.username) throw { code: "NEED_USERNAME", message: "" };
    return { host: "h", port: 22, username: req.username };
  };
  const off = ui.onDialogs((stack) => stack[0] && (ui.popDialog(stack[0]), stack[0].resolve("student")));
  await p.connect();
  off();
  assert.equal(p.status, "connected");
  assert.equal(p.target.username, "student");
  assert.equal(p.target.label, "web");
});

test("closing the tab while a question is open does not reconnect or write to it", async () => {
  const { p } = pane();
  core.handlers.ssh_open = () => {
    throw { code: "NEED_PASSWORD", message: "" };
  };
  const asked = [];
  const off = ui.onDialogs((stack) => stack[0] && asked.push(stack[0]));
  const done = p.connect();
  await tick(5);
  p.dispose();
  const written = p.term.written;
  asked[0].resolve(null);
  await done;
  off();
  ui.popDialog(asked[0]);
  assert.equal(calls("ssh_open").length, 1);
  assert.equal(p.term.written, written);
});

test("a window resized while connecting is reported to the server", async () => {
  const { p } = pane();
  const gate = deferred();
  core.handlers.ssh_open = () => gate.promise;
  const done = p.connect();
  await tick(5);
  p.term.resizeTo(132, 43);
  await tick(80);
  assert.equal(calls("ssh_resize").length, 0, "not connected yet");
  gate.resolve({ host: "h", port: 22, username: "u" });
  await done;
  await tick(80);
  assert.deepEqual(calls("ssh_resize").map((r) => [r.cols, r.rows]), [[132, 43]]);
});

test("a shell that ends at once is shown as disconnected, not as connected", async () => {
  const { p, log } = pane();
  core.handlers.ssh_open = async ({ onEvent }) => {
    onEvent.onmessage({ type: "closed", reason: "셸이 종료되었습니다", exitStatus: 1 });
    return { host: "h", port: 22, username: "u" };
  };
  await p.connect();
  assert.equal(p.status, "disconnected");
  assert.equal(log.connected, 0);
});

test("Ctrl+wheel changes the font size setting, and other settings do not undo it", async () => {
  const { p } = pane();
  const before = getSettings().fontSize;
  p.zoom(1);
  p.zoom(1);
  updateSettings({ sidebarVisible: false });
  assert.equal(p.term.options.fontSize, before + 2);
  assert.equal(getSettings().fontSize, before + 2);
});

test("the status bar is refreshed when the terminal size changes", () => {
  const { p, log } = pane();
  const before = log.changes;
  p.term.resizeTo(100, 30);
  assert.equal(log.changes, before + 1);
});
