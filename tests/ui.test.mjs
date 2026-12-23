import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { act, click, core, createElement as h, deferred, load, press, render, stop, tick, type } from "./harness.mjs";

const { DialogHost, Modal } = await load("Dialogs.tsx");
const { SessionDialog } = await load("SessionDialog.tsx");
const { ContextMenuHost } = await load("ContextMenu.tsx");
const { Sidebar } = await load("Sidebar.tsx");
const { SftpView } = await load("SftpView.tsx");
const { runningIn } = await load("transfers.ts");
const { ui } = await load("ui.ts");
after(stop);
beforeEach(() => {
  core.calls.length = 0;
  core.handlers = {};
});

const calls = (cmd) => core.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const byText = (host, sel, text) => [...host.querySelectorAll(sel)].find((e) => e.textContent.includes(text));
const settle = (ms = 5) => act(() => tick(ms));
const secret = (detail) => ui.askSecret({ title: "비밀번호 입력", detail, label: "비밀번호", allowSave: false });

test("a second password question does not wipe what is being typed into the first", async () => {
  const v = await render(h(DialogHost));
  let first, second;
  await act(async () => void (first = secret("a")));
  await type(v.host.querySelector("input"), "half-typed");
  await act(async () => void (second = secret("b")));
  assert.equal(v.host.querySelector("input").value, "half-typed");
  await click(byText(v.host, "button", "연결"), "click");
  await act(async () => v.host.querySelector("form")?.requestSubmit?.());
  assert.equal((await first).value, "half-typed");
  assert.equal(v.host.querySelector("input").value, "", "the next question starts empty");
  await press("Escape");
  assert.equal(await second, null);
  await v.unmount();
});

test("two text questions in a row do not share their text", async () => {
  const v = await render(h(DialogHost));
  let a, b;
  await act(async () => {
    a = ui.askText("one", "x", "first");
    b = ui.askText("two", "x", "second");
  });
  await press("Escape");
  assert.equal(v.host.querySelector("input").value, "second");
  await press("Escape");
  assert.deepEqual([await a, await b], [null, null]);
  await v.unmount();
});

test("Esc closes only the dialog on top", async () => {
  const closed = [];
  const m = (name) => h(Modal, { title: name, footer: null, onClose: () => closed.push(name) }, name);
  const v = await render(h("div", null, m("session form")));
  const top = await render(m("password"));
  await press("Escape");
  assert.deepEqual(closed, ["password"]);
  await top.unmount();
  await press("Escape");
  assert.deepEqual(closed, ["password", "session form"]);
  await v.unmount();
});

test("a click beside the session form does not throw away what was typed", async () => {
  let closed = 0;
  const v = await render(h(SessionDialog, { groups: [], secretsSupported: false, onClose: () => closed++, onSaved() {} }));
  await type(v.host.querySelector("input"), "10.1.2.3");
  await click(v.host.querySelector(".modal-back"), "mousedown");
  assert.equal(closed, 0);
  await press("Escape");
  assert.equal(closed, 1);
  await v.unmount();
});

const session = { id: "s1", name: "web", host: "10.0.0.1", port: 22, username: "u", auth: "password", group: "Lab", description: "", hasPassword: false, hasPassphrase: false };
const sidebar = (extra = {}) =>
  h("div", null, h(ContextMenuHost), h(DialogHost), h(Sidebar, { sessions: [session], groups: ["Lab", "Lab/VM"], width: 240, activeSessionIds: new Set(), onConnect() {}, onSftp() {}, onEdit() {}, onNew() {}, onImport() {}, reload() {}, ...extra }));

test("right-click on a session shows the menu of that session", async () => {
  let edited = null;
  const v = await render(sidebar({ onEdit: (s) => (edited = s.id) }));
  await click(v.host.querySelector(".session"), "contextmenu");
  const items = [...v.host.querySelectorAll(".ctx-item span")].map((e) => e.textContent);
  assert.deepEqual(items, ["연결", "SFTP 열기", "편집…", "세션 복제", "그룹 이동…", "삭제"]);
  await click(byText(v.host, ".ctx-item", "편집"));
  assert.equal(edited, "s1");
  await v.unmount();
});

test("renaming a group is one call to the core, sub-groups included", async () => {
  const v = await render(sidebar());
  await click(byText(v.host, ".group", "Lab"), "contextmenu");
  await click(byText(v.host, ".ctx-item", "이름 바꾸기"));
  await type(v.host.querySelector(".modal input"), "Lab/VM");
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  assert.deepEqual(calls("group_rename"), [{ old: "Lab", new: "Lab/VM" }]);
  await v.unmount();
});

// ---------------------------------------------------------------- SFTP tab

const file = (name) => ({ name, path: `/srv/${name}`, isDir: false, isLink: false, size: 3, hidden: false });
const sftp = (target = {}) =>
  h("div", null, h(DialogHost), h(SftpView, { tabId: "t1", target: { host: "h", port: 22, username: "u", auth: "password", label: "web", ...target }, startPath: "/srv", home: "/home/me", visible: true, onConnected() {} }));
const opened = { home: "/home/u", start: "/srv", host: "h", username: "u" };
const gone = { code: "NOT_CONNECTED", message: "서버와의 연결이 끊어졌습니다. 다시 연결하세요." };

test("SFTP asks for a missing user name instead of giving up", async () => {
  core.handlers = {
    local_list: () => [],
    sftp_list: () => [],
    sftp_open: ({ req }) => {
      if (!req.username) throw { code: "NEED_USERNAME", message: "사용자 이름이 필요합니다" };
      return opened;
    },
  };
  const v = await render(sftp({ username: "", sessionId: "s1" }));
  await settle();
  await type(v.host.querySelector(".modal input"), "student");
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  assert.equal(calls("sftp_open").at(-1).req.username, "student");
  assert.ok(!v.host.querySelector(".sftp-status"), "connected");
  await v.unmount();
});

test("a lost SFTP connection offers reconnect and returns to the same folder", async () => {
  core.handlers = { local_list: () => [], sftp_open: () => opened, sftp_list: () => [{ ...file("sub"), isDir: true }] };
  const v = await render(sftp());
  await settle();
  await click(byText(v.host, ".file-row", "sub"), "dblclick");
  await settle();
  core.handlers.sftp_list = () => {
    throw gone;
  };
  await click(v.host.querySelectorAll('[title="새로 고침 (F5)"]')[1]);
  await settle();
  core.handlers.sftp_list = () => [];
  await click(byText(v.host, ".sftp-status button", "다시 연결"));
  await settle();
  assert.equal(calls("sftp_open").at(-1).startPath, "/srv/sub");
  assert.ok(!v.host.querySelector(".sftp-status"));
  await v.unmount();
});

test("a transfer that cannot start is shown as failed, not as running for ever", async () => {
  core.handlers = { local_list: () => [], sftp_open: () => opened, sftp_list: () => [file("a.txt")] };
  const v = await render(sftp());
  await settle();
  core.handlers.sftp_transfer = () => {
    throw gone;
  };
  await click(byText(v.host, ".file-row", "a.txt"), "dblclick");
  await settle();
  assert.ok(v.host.querySelector(".xfer.failed"));
  assert.ok(byText(v.host, ".sftp-status button", "다시 연결"));
  await v.unmount();
});

test("closing the tab while SFTP is still connecting asks nothing afterwards", async () => {
  const gate = deferred();
  core.handlers = { local_list: () => [], sftp_open: () => gate.promise };
  const dialogs = await render(h(DialogHost));
  const v = await render(h(SftpView, { tabId: "t1", target: { host: "h", port: 22, username: "u", auth: "password", label: "web" }, startPath: null, home: "/home/me", visible: true, onConnected() {} }));
  await settle();
  await v.unmount();
  gate.reject({ code: "NEED_PASSWORD", message: "" });
  await settle();
  assert.ok(!dialogs.host.querySelector(".modal"));
  await dialogs.unmount();
});

test("the tab knows how many transfers run, and names the files that failed", async () => {
  const gate = deferred();
  core.handlers = { local_list: () => [], sftp_open: () => opened, sftp_list: () => [file("a.txt")], sftp_transfer: () => gate.promise };
  const v = await render(sftp());
  await settle();
  await click(byText(v.host, ".file-row", "a.txt"), "dblclick");
  await settle();
  assert.equal(runningIn("t1"), 1);
  const ch = calls("sftp_transfer")[0].onEvent;
  await act(async () => {
    ch.onmessage({ type: "failed", file: "/srv/b.txt", error: "권한이 없습니다" });
    ch.onmessage({ type: "finished", ok: false, cancelled: false, error: "권한이 없습니다", bytes: 0, seconds: 1 });
    gate.reject({ code: "PERMISSION_DENIED", message: "권한이 없습니다" });
  });
  await settle();
  assert.equal(runningIn("t1"), 0);
  assert.match(v.host.querySelector(".xfer .err").title, /b\.txt: 권한이 없습니다/);
  await v.unmount();
});

test("a double click on one host-key question does not accept the next one", async () => {
  const v = await render(h(DialogHost));
  const ev = { type: "hostKey", host: "h", port: 22, algorithm: "ssh-ed25519", fingerprint: "SHA256:x" };
  let first, second;
  await act(async () => {
    first = ui.askHostKey({ ...ev, requestId: "1", status: "new" });
    second = ui.askHostKey({ ...ev, requestId: "2", status: "changed", oldFingerprint: "SHA256:y" });
  });
  const accept = () => [...v.host.querySelectorAll(".modal-foot button")].at(-1);
  await settle(700);
  await click(accept());
  await click(accept());
  assert.equal(await first, true);
  assert.match(v.host.querySelector(".modal").textContent, /변경되었습니다/, "the warning is still on screen");
  await settle(700);
  await click(accept());
  assert.equal(await second, true, "after a moment it can be answered");
  await v.unmount();
});
