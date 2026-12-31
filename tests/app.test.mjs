import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { act, click, core, createElement as h, deferred, load, press, render, stop, tick, type } from "./harness.mjs";

const { DialogHost, ToastHost } = await load("Dialogs.tsx");
const { SftpView } = await load("SftpView.tsx");
const { App } = await load("App.tsx");
after(stop);
beforeEach(() => {
  core.calls.length = 0;
  core.handlers = {};
});

const calls = (cmd) => core.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const byText = (host, sel, text) => [...host.querySelectorAll(sel)].find((e) => e.textContent.includes(text));
const settle = (ms = 5) => act(() => tick(ms));
const file = (name) => ({ name, path: `/srv/${name}`, isDir: false, isLink: false, size: 3, hidden: false });
const opened = { home: "/home/u", start: "/srv", host: "h", username: "u" };
const gone = { code: "NOT_CONNECTED", message: "gone" };
const needName = ({ req }) => {
  if (!req.username) throw { code: "NEED_USERNAME", message: "" };
};
const answer = async (v, text) => {
  await type(v.host.querySelector(".modal input"), text);
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle(20);
};
const refreshRemote = (v) => click(v.host.querySelectorAll('[title="새로 고침 (F5)"]')[1]);
const reconnect = (v) => click(byText(v.host, ".sftp-status button", "다시 연결"));

// ---------------------------------------------------------------- one SFTP tab

const sftp = (target = {}) =>
  h(
    "div",
    null,
    h(DialogHost),
    h(SftpView, {
      tabId: "t1",
      target: { host: "h", port: 22, username: "u", auth: "password", label: "web", ...target },
      startPath: "/srv",
      home: "/home/me",
      visible: true,
      onConnected() {},
    }),
  );

test("an SFTP tab says when the password could not be stored", async () => {
  core.handlers = { local_list: () => [], sftp_list: () => [], sftp_open: () => ({ ...opened, warning: "비밀번호를 저장하지 못했습니다: 이유" }) };
  const v = await render(h("div", null, sftp(), h(ToastHost)));
  await settle();
  assert.match(v.host.querySelector(".toast.error")?.textContent ?? "", /저장하지 못했습니다/);
  assert.ok(!v.host.querySelector(".sftp-status"), "connected all the same");
  await v.unmount();
});

test("without a folder on the server nothing is uploaded: it would end up in the home folder", async () => {
  core.handlers = {
    local_list: () => [{ ...file("mine.txt"), path: "C:\\mine.txt" }],
    sftp_open: () => opened,
    sftp_list: () => {
      throw { code: "PERMISSION_DENIED", message: "권한이 없습니다" };
    },
  };
  const v = await render(h("div", null, sftp(), h(ToastHost)));
  await settle();
  await click(byText(v.host, ".file-row", "mine.txt"), "dblclick");
  await settle();
  assert.equal(calls("sftp_transfer").length, 0);
  assert.match(v.host.querySelector(".toasts").textContent, /서버 폴더를 먼저/);
  await v.unmount();
});

test("a mistyped user name in an SFTP tab can be corrected", async () => {
  core.handlers = {
    local_list: () => [],
    sftp_list: () => [],
    sftp_open: (a) => {
      needName(a);
      throw { code: "AUTH_FAILED", message: "bad" };
    },
  };
  const v = await render(sftp({ username: "", sessionId: "s1" }));
  await settle();
  await answer(v, "typo");
  assert.match(v.host.querySelector(".modal").textContent, /typo@h:22/);
  await press("Escape");
  await settle();
  await reconnect(v);
  await settle();
  assert.equal(calls("sftp_open").at(-1).req.username, "", "asks for the name again, like the terminal");
  await press("Escape");
  await settle();
  await v.unmount();
});

test("files that arrived before the connection dropped show up in the local panel", async () => {
  core.handlers = { local_list: () => [], sftp_open: () => opened, sftp_list: () => [file("a.txt")] };
  const v = await render(sftp());
  await settle();
  const before = calls("local_list").length;
  core.handlers.sftp_transfer = () => {
    throw gone;
  };
  await click(byText(v.host, ".file-row", "a.txt"), "dblclick");
  await settle();
  assert.equal(calls("local_list").length, before + 1);
  assert.ok(v.host.querySelector(".sftp-status"), "and reconnect is offered");
  await v.unmount();
});

test("a late failure of the old connection does not break the new one", async () => {
  const old = deferred();
  core.handlers = { local_list: () => [], sftp_open: () => opened, sftp_list: () => [file("a.txt")], sftp_transfer: () => old.promise };
  const v = await render(sftp());
  await settle();
  await click(byText(v.host, ".file-row", "a.txt"), "dblclick");
  core.handlers.sftp_list = () => {
    throw gone;
  };
  await refreshRemote(v);
  await settle();
  core.handlers.sftp_list = () => [];
  await reconnect(v);
  await settle();
  assert.ok(!v.host.querySelector(".sftp-status"), "connected again");
  old.reject(gone);
  await settle();
  assert.ok(!v.host.querySelector(".sftp-status"), "still connected");
  await v.unmount();
});

// ---------------------------------------------------------------- the whole app

const session = (id, username = "u") => ({
  id,
  name: id,
  host: `10.0.0.${id.length}`,
  port: 22,
  username,
  auth: "password",
  group: "",
  description: "",
  hasPassword: false,
  hasPassphrase: false,
});
const app = async (more = {}) => {
  core.handlers = {
    app_info: () => ({ version: "x", portable: false, secretsSupported: false, platform: "linux", home: "/home/me" }),
    settings_get: () => null,
    sessions_list: () => ({ sessions: ["a", "bb", "ccc"].map((n) => session(n)), groups: [] }),
    ssh_open: ({ req }) => ({ host: req.host, port: 22, username: "u" }),
    local_list: () => [],
    sftp_open: () => opened,
    sftp_list: () => [file("a.txt")],
    ...more,
  };
  const v = await render(h(App));
  await settle(40);
  return v;
};
const row = (v, name) => [...v.host.querySelectorAll(".tree-row.session")].find((e) => e.querySelector(".tree-name").textContent === name);
const tabs = (v) => [...v.host.querySelectorAll(".tab")];
const titles = (v) => tabs(v).map((t) => t.querySelector(".tab-title").textContent);
const menu = async (v, el, item) => {
  await click(el, "contextmenu");
  await click(byText(v.host, ".ctx-item", item));
  await settle(40);
};
const openTerminal = async (v, name) => {
  await click(row(v, name), "dblclick");
  await settle(40);
};

test("late clipboard and IME text cannot follow a tab change or split", async () => {
  const { getPane } = await load("terminal.ts");
  const clipboard = deferred();
  const v = await app({ readText: () => clipboard.promise });
  try {
    await openTerminal(v, "a");
    const p = getPane(calls("ssh_open")[0].paneId);
    const paste = p.pasteFromClipboard();
    await openTerminal(v, "bb");
    p.term.on.data("한");
    await click(tabs(v)[0], "mousedown");
    clipboard.resolve("old");
    await paste;
    assert.equal(p.term.pasted, undefined, "even after returning to the same tab");
    const second = deferred();
    core.handlers.readText = () => second.promise;
    await click(p.el, "contextmenu");
    await click(v.host.querySelector('[title*="Ctrl+Shift+E"]'));
    await settle(60);
    second.resolve("old split");
    p.term.on.data("글");
    const other = getPane(calls("ssh_open").at(-1).paneId);
    other.term.on.data("한글😀");
    await settle();
    assert.deepEqual([p.term.pasted, calls("ssh_write")], [undefined, [{ paneId: other.id, data: "한글😀" }]]);
    p.term.on.data("\x1b[1;1R"); // terminal's own response to a cursor position query
    assert.equal(calls("ssh_write").at(-1).paneId, p.id);
  } finally {
    await v.unmount();
  }
});

test("opening and switching tabs reveals the selected tab in the strip", async () => {
  const seen = [];
  const original = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = function () { if (this.matches(".tab")) seen.push(this); };
  const v = await app();
  try {
    await openTerminal(v, "a");
    await openTerminal(v, "bb");
    assert.ok(seen.at(-1) === tabs(v)[1]);
    await click(tabs(v)[0], "mousedown");
    assert.ok(seen.at(-1) === tabs(v)[0]);
  } finally {
    if (original) HTMLElement.prototype.scrollIntoView = original;
    else delete HTMLElement.prototype.scrollIntoView;
    await v.unmount();
  }
});

test("closing the workspace disposes every split and ignores late restoration", async () => {
  const { getPane } = await load("terminal.ts");
  const v = await app();
  await openTerminal(v, "a");
  await click(v.host.querySelector('[title*="Ctrl+Shift+E"]'));
  await settle(60);
  await openTerminal(v, "bb");
  const ids = calls("ssh_open").map(({ paneId }) => paneId);
  await v.unmount();
  assert.equal(ids.length, 3);
  assert.ok(ids.every((id) => !getPane(id)));
  const workspace = deferred();
  const late = await app({
    sessions_list: () => ({ sessions: [{ ...session("a"), hasPassword: true }], groups: [] }),
    settings_get: ({ key }) => key === "workspace" ? workspace.promise : null,
  });
  await late.unmount();
  workspace.resolve(JSON.stringify({ tabs: [{ root: { kind: "pane", target: { sessionId: "a" } } }] }));
  await settle(60);
  assert.equal(calls("ssh_open").length, 3);
});

test('"close other tabs" asks once before cancelling running transfers', async () => {
  const v = await app({ sftp_transfer: () => new Promise(() => {}) });
  await menu(v, row(v, "a"), "SFTP 열기");
  await click(byText(v.host, ".file-row", "a.txt"), "dblclick");
  await openTerminal(v, "bb");
  await menu(v, tabs(v).at(-1), "다른 탭 모두 닫기");
  assert.match(v.host.querySelector(".modal").textContent, /전송 1개/);
  await press("Escape");
  await settle();
  assert.deepEqual([tabs(v).length, calls("sftp_close").length], [2, 0], "nothing closed");
  await menu(v, tabs(v).at(-1), "다른 탭 모두 닫기");
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  assert.deepEqual([titles(v), calls("sftp_close").length], [["bb"], 1]);
  await v.unmount();
});

test('"close other tabs" closes all of them', async () => {
  const v = await app();
  for (const n of ["a", "bb", "ccc"]) await openTerminal(v, n);
  assert.deepEqual(titles(v), ["a", "bb", "ccc"]);
  await menu(v, tabs(v)[0], "다른 탭 모두 닫기");
  assert.deepEqual(titles(v), ["a"]);
  await v.unmount();
});

test("a server with EUC-KR: chosen for one tab, it goes along to SFTP, copies and reconnects", async () => {
  const v = await app({
    sessions_list: () => ({ sessions: [session("a"), { ...session("bb"), encoding: "euc-kr" }], groups: [] }),
    // the core decides: what the tab says, or else what the session says
    ssh_open: ({ req }) => ({ host: req.host, port: 22, username: "u", encoding: (req.encoding ?? (req.sessionId === "bb" ? "euc-kr" : "")) || "utf-8" }),
  });
  const status = () => v.host.querySelector(".statusbar").textContent;
  const terminal = () => v.host.querySelector(".xterm-host");
  await openTerminal(v, "a");
  assert.match(status(), /UTF-8/);
  assert.equal(calls("ssh_open")[0].req.encoding, undefined, "the session decides");
  await settle(500); // the new tab is saved before
  await click(terminal(), "contextmenu", { ctrlKey: true });
  await click(byText(v.host, ".ctx-item", "이 창의 한글을 EUC-KR로 읽기"));
  await settle();
  assert.match(status(), /EUC-KR/);
  assert.equal(calls("ssh_set_encoding")[0].encoding, "euc-kr");
  // it is still there after a restart, although nothing else happened in the tab
  await settle(500);
  const saved = JSON.parse(calls("settings_set").filter((c) => c.key === "workspace").at(-1).value);
  assert.equal(saved.tabs[0].root.target.encoding, "euc-kr");
  await menu(v, tabs(v)[0], "SFTP 열기");
  assert.equal(calls("sftp_open")[0].req.encoding, "euc-kr");
  await menu(v, tabs(v).at(-1), "파일 이름을 UTF-8로 읽기");
  assert.equal(calls("sftp_open").at(-1).req.encoding, "");
  await menu(v, tabs(v)[0], "다시 연결");
  assert.equal(calls("ssh_open").at(-1).req.encoding, "euc-kr");
  await openTerminal(v, "bb");
  assert.match(status(), /EUC-KR/);
  // the session may be deleted later: the tab still knows how this server writes
  assert.deepEqual([calls("ssh_open").at(-1).req.encoding, calls("ssh_open").at(-1).req.sessionEncoding], [undefined, "euc-kr"]);
  await v.unmount();
});

test("a restored tab says how the server writes before it is connected", async () => {
  const pane = (target) => ({ kind: "pane", target: { host: "h", port: 22, username: "u", auth: "password", label: "x", ...target } });
  const tabsOf = [pane({ sessionId: "bb" }), pane({ sessionId: "deleted", sessionEncoding: "euc-kr" }), pane({ sessionId: "bb", encoding: "" })];
  const workspace = { tabs: tabsOf.map((root) => ({ root })), active: 0 };
  const v = await app({
    sessions_list: () => ({ sessions: [{ ...session("bb"), encoding: "euc-kr", hasPassword: false }], groups: [] }),
    settings_get: ({ key }) => (key === "workspace" ? JSON.stringify(workspace) : null),
  });
  await settle(50);
  for (const [i, says] of [/EUC-KR/, /EUC-KR/, /UTF-8/].entries()) {
    await click(tabs(v)[i], "mousedown");
    assert.match(v.host.querySelector(".statusbar").textContent, says, `tab ${i}`);
  }
  await v.unmount();
});

test("a renamed SFTP tab keeps its name after a reconnect", async () => {
  const v = await app();
  await menu(v, row(v, "a"), "SFTP 열기");
  await click(tabs(v)[0], "dblclick");
  await answer(v, "backup");
  assert.deepEqual(titles(v), ["backup"]);
  core.handlers.sftp_list = () => {
    throw gone;
  };
  await refreshRemote(v);
  await settle();
  core.handlers.sftp_list = () => [];
  await reconnect(v);
  await settle();
  assert.ok(!v.host.querySelector(".sftp-status"));
  assert.deepEqual(titles(v), ["backup"]);
  await v.unmount();
});

test("the user name typed in an SFTP tab reaches a terminal opened from it", async () => {
  const v = await app({
    sessions_list: () => ({ sessions: [session("a", "")], groups: [] }),
    sftp_open: (a) => (needName(a), { ...opened, username: a.req.username }),
    ssh_open: (a) => (needName(a), { host: "h", port: 22, username: a.req.username }),
  });
  await menu(v, row(v, "a"), "SFTP 열기");
  await answer(v, "student");
  await menu(v, tabs(v)[0], "터미널 열기");
  assert.deepEqual(calls("ssh_open").map((c) => c.req.username), ["student"]);
  await v.unmount();
});

test("restored split panes of a session without a user name: one name wakes them all", async () => {
  const target = { sessionId: "a", host: "10.0.0.1", port: 22, username: "", auth: "password", label: "a" };
  const pane = { kind: "pane", target };
  const workspace = { tabs: [{ root: { kind: "split", dir: "row", ratio: 0.5, a: pane, b: pane } }], active: 0 };
  const v = await app({
    sessions_list: () => ({ sessions: [session("a", "")], groups: [] }),
    settings_get: ({ key }) => (key === "workspace" ? JSON.stringify(workspace) : null),
    ssh_open: (a) => (needName(a), { host: "h", port: 22, username: a.req.username }),
  });
  await click(v.host.querySelector(".pane-btn"));
  await settle(20);
  await answer(v, "student");
  assert.ok(!v.host.querySelector(".modal"), "asked once");
  assert.deepEqual(calls("ssh_open").map((c) => c.req.username), ["", "student", "student"]);
  await v.unmount();
});

test("a password that 1.2.1 kept in the address of a tab is gone after the start", async () => {
  const pane = (username) => ({ kind: "pane", target: { host: "h", port: 22, username, auth: "auto", label: `${username}@h` } });
  const workspace = { tabs: [{ root: pane("root:SECRET") }, { root: pane("bob") }], active: 0 };
  const v = await app({ settings_get: ({ key }) => (key === "workspace" ? JSON.stringify(workspace) : null) });
  await settle(500);
  assert.deepEqual(titles(v), ["root@h", "bob@h"]);
  assert.doesNotMatch(v.host.innerHTML, /SECRET/);
  const saved = calls("settings_set").filter((c) => c.key === "workspace").at(-1).value;
  assert.match(saved, /"username":"root"/);
  assert.doesNotMatch(saved, /SECRET/);
  await v.unmount();
});

test("a password typed into the start page is refused and does not stay there", async () => {
  const v = await app();
  const input = v.host.querySelector(".home-search input");
  await type(input, "root:SECRET@h");
  await act(async () => input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  await settle(20);
  assert.equal(input.value, "");
  assert.equal(calls("ssh_open").length, 0);
  await v.unmount();
});
