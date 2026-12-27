import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { act, click, core, createElement as h, deferred, drag, dragData, load, press, render, stop, tick, type } from "./harness.mjs";

const { DialogHost, Modal } = await load("Dialogs.tsx");
const { SessionDialog } = await load("SessionDialog.tsx");
const { ContextMenuHost } = await load("ContextMenu.tsx");
const { Sidebar } = await load("Sidebar.tsx");
const { SftpView } = await load("SftpView.tsx");
const { runningIn } = await load("transfers.ts");
const { ui } = await load("ui.ts");
const { ImportDialog } = await load("ImportDialog.tsx");
const { errMsg, fmtSize, hasPassword, parseQuick, plain, withoutPassword } = await load("api.ts");
const { refuseForeignDrops } = await load("drops.ts");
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
  assert.match(v.host.querySelector(".xfer-notes").textContent, /b\.txt: 권한이 없습니다/);
  await v.unmount();
});

test("what is left on the server is shown, whatever else happened and however it ended", async () => {
  core.handlers = { local_list: () => [], sftp_open: () => opened, sftp_list: () => [file("a.txt")], sftp_transfer: () => null };
  const v = await render(sftp());
  await settle();
  for (const end of [{ ok: true, cancelled: false }, { ok: false, cancelled: true }, { ok: false, cancelled: false, error: "x" }]) {
    await click(byText(v.host, ".file-row", "a.txt"), "dblclick");
    const ch = calls("sftp_transfer").at(-1).onEvent;
    await act(async () => {
      for (let i = 0; i < 100; i++) ch.onmessage({ type: "skipped", file: `/srv/${i}`, reason: "이미 있음" });
      for (let i = 0; i < 300; i++) ch.onmessage({ type: "failed", file: `/srv/x${i}\n/srv/b: 전송 완료`, error: "권한이\n없습니다" });
      ch.onmessage({ type: "note", file: "/srv/.a.\u202e.tacpart", text: "직접 지우세요" });
      ch.onmessage({ type: "finished", bytes: 0, seconds: 1, ...end });
    });
    await settle();
    const lines = [...v.host.querySelector(".xfers-list .xfer-notes").children].map((e) => e.textContent);
    assert.deepEqual(lines.slice(0, 2), ["/srv/.a.\ufffd.tacpart: 직접 지우세요", "/srv/x0\ufffd/srv/b: 전송 완료: 권한이 없습니다"]);
    assert.equal(lines.length, 202, "one line for each, and an end");
    await click(byText(v.host, ".xfers-head button", "완료 항목 지우기"));
  }
  await v.unmount();
});

test("a transfer that left something out is not called done, and says what is missing", async () => {
  core.handlers = { local_list: () => [], sftp_open: () => opened, sftp_list: () => [file("a.txt")], sftp_transfer: () => null };
  const v = await render(sftp());
  await settle();
  for (const [reason, lines] of [["이미 있음", 0], ["심볼릭 링크 폴더는 따라가지 않음", 1]]) {
    await click(byText(v.host, ".file-row", "a.txt"), "dblclick");
    const ch = calls("sftp_transfer").at(-1).onEvent;
    await act(async () => {
      ch.onmessage({ type: "skipped", file: "/srv/link", reason });
      ch.onmessage({ type: "finished", ok: true, cancelled: false, bytes: 0, seconds: 1 });
    });
    await settle();
    const text = v.host.querySelector(".xfer-info").textContent;
    assert.ok(text.includes("1개 건너뜀") && !text.includes("완료"), text);
    assert.equal(v.host.querySelectorAll(".xfers-list .xfer-notes > div").length, lines);
    await click(byText(v.host, ".xfers-head button", "완료 항목 지우기"));
  }
  await v.unmount();
});

test("a slow transfer has a speed that people can read", () => {
  assert.deepEqual([0, 0.5910977632698086, 326.772690789299, 1023.4, 1023.7, 1536, 5e9].map(fmtSize), ["0 B", "1 B", "327 B", "1023 B", "1.0 KB", "1.5 KB", "4.7 GB"]);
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

// ---------------------------------------------------------------- saved secrets

test("a saved key passphrase can be deleted without deleting the session", async () => {
  const v = await render(sidebar({ sessions: [{ ...session, auth: "key", hasPassphrase: true }] }));
  await click(v.host.querySelector(".session"), "contextmenu");
  assert.ok(!byText(v.host, ".ctx-item", "저장된 비밀번호 삭제"));
  await click(byText(v.host, ".ctx-item", "저장된 키 암호 삭제"));
  await settle();
  assert.deepEqual(calls("session_forget_passphrase"), [{ id: "s1" }]);
  assert.equal(calls("session_delete").length, 0);
  await v.unmount();
});

test("the session form keeps, replaces or deletes the saved passphrase", async () => {
  const saved = async (change) => {
    core.calls.length = 0;
    core.handlers = { session_save: () => ({ id: "s1" }) };
    const initial = { ...session, auth: "key", keyPath: "/k", hasPassphrase: true };
    const v = await render(h(SessionDialog, { initial, groups: [], secretsSupported: true, onClose() {}, onSaved() {} }));
    await change(v);
    await act(async () => v.host.querySelector(".modal").requestSubmit());
    await settle();
    await v.unmount();
    return calls("session_save")[0].input.passphrase;
  };
  const drop = (v) => byText(v.host, ".check", "저장된 키 암호 삭제").querySelector("input");
  assert.equal(await saved(async () => {}), undefined, "kept");
  assert.equal(await saved((v) => click(drop(v))), "", "deleted");
  assert.equal(await saved((v) => type(v.host.querySelector('input[type="password"]'), "new")), "new");
  assert.equal(await saved((v) => click(byText(v.host, ".seg button", "비밀번호"))), "", "a session without a key keeps none");
});

test("the session form keeps and changes the character encoding", async () => {
  const saved = async (encoding, button) => {
    core.calls.length = 0;
    core.handlers = { session_save: () => ({ id: "s1" }) };
    const v = await render(h(SessionDialog, { initial: { ...session, encoding }, groups: [], secretsSupported: true, onClose() {}, onSaved() {} }));
    if (button) await click(byText(v.host, ".seg button", button));
    await act(async () => v.host.querySelector(".modal").requestSubmit());
    await settle();
    await v.unmount();
    return calls("session_save")[0].input.encoding;
  };
  assert.equal(await saved(undefined), "");
  assert.equal(await saved("euc-kr"), "euc-kr", "kept");
  assert.equal(await saved("", "EUC-KR"), "euc-kr");
  assert.equal(await saved("euc-kr", "UTF-8"), "");
});

test("a password in the quick connect address is refused, not stored", () => {
  for (const s of ["root:secret@10.0.0.1", "ssh root:se@cret@10.0.0.1 -p 22", ":x@h"]) {
    assert.equal(hasPassword(s), true, s);
    assert.equal(parseQuick(s), null, s);
  }
  assert.deepEqual(parseQuick("root@[::1]:2222"), { host: "::1", port: 2222, username: "root" });
  assert.deepEqual(parseQuick("root@h:2222"), { host: "h", port: 2222, username: "root" });
  assert.equal(hasPassword("fe80::1"), false);
  assert.equal(withoutPassword("root:se@cret@h"), "root@h");
  assert.equal(withoutPassword("root@h"), "root@h");
});

test("the session form takes no address with a user or password in it", async () => {
  const v = await render(h(SessionDialog, { groups: [], secretsSupported: false, onClose() {}, onSaved() {} }));
  await type(v.host.querySelector("input"), "root:secret@10.0.0.1");
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  assert.match(v.host.querySelector(".form-error").textContent, /주소만/);
  assert.equal(calls("session_save").length, 0);
  await v.unmount();
});

// ---------------------------------------------------------------- names and drops from outside

test("names cannot hide what they are", () => {
  assert.equal(plain("invoice\u202efdp.exe"), "invoice\ufffdfdp.exe");
  assert.equal(plain("a\nb\x1b\x9b\u2066"), "a\ufffdb\ufffd\ufffd\ufffd");
  assert.equal(plain("한글 파일 é 🐱.txt"), "한글 파일 é 🐱.txt");
  for (const c of "\u00ad\u115f\u1160\u180e\u2028\u2029\u3164\uffa0") assert.equal(plain(`a${c}b`), "a\ufffdb", c.codePointAt(0).toString(16));
  assert.equal(plain("👨\u200d👩\u200d👧 می\u200cخواهم"), "👨\u200d👩\u200d👧 می\u200cخواهم", "emoji and Persian words are made with these");
  assert.equal(errMsg({ message: "a\nb\u202e" }), "a\nb\ufffd");
});

const both = async (local, remote) => {
  core.handlers = { local_list: () => local, sftp_open: () => opened, sftp_list: () => remote };
  const v = await render(sftp());
  await settle();
  return v;
};
const panel = (v, n) => v.host.querySelectorAll(".panel")[n];
const all = async (v, n) => {
  const rows = [...panel(v, n).querySelectorAll(".file-row:not(.header)")];
  for (const r of rows) await click(r, "click", { ctrlKey: true });
  return rows;
};

test("only the files named in the question may be overwritten", async () => {
  const v = await both([file("a.txt"), file("new\u202e.txt")], [file("a.txt")]);
  await all(v, 0);
  await click(panel(v, 0).querySelector(".file-row:not(.header)"), "contextmenu");
  const menu = await render(h(ContextMenuHost));
  await click(panel(v, 0).querySelector(".file-row:not(.header)"), "contextmenu");
  await click(byText(menu.host, ".ctx-item", "업로드"));
  await settle();
  const text = v.host.querySelector(".modal").textContent;
  assert.match(text, /1개 항목/);
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  const items = calls("sftp_transfer")[0].items;
  assert.deepEqual(items.map((i) => [i.src, i.overwrite]).sort(), [["/srv/a.txt", true], ["/srv/new\u202e.txt", false]]);
  await menu.unmount();
  await v.unmount();
});

test("a download that gets another name on this PC is compared by that name", async () => {
  const v = await both([file("a_b.txt")], [{ ...file("a:b.txt"), localName: "a_b.txt" }]);
  await click(byText(panel(v, 1), ".file-row", "a:b.txt"), "dblclick");
  await settle();
  assert.match(v.host.querySelector(".modal").textContent, /이미 있습니다/);
  await press("Escape");
  await settle();
  assert.equal(calls("sftp_transfer").length, 0);
  await v.unmount();
});

test("a drop only moves what was picked up in the other panel", async () => {
  const v = await both([], [file("a.txt")]);
  const table = panel(v, 0).querySelector(".file-table");
  // another program can offer data under the same name
  await drag(table, "drop", dragData({ "application/x-tac-remote": JSON.stringify([{ ...file("x"), path: "/etc/shadow" }]) }));
  await settle();
  assert.equal(calls("sftp_transfer").length, 0);
  const data = dragData();
  await drag(byText(panel(v, 1), ".file-row", "a.txt"), "dragstart", data);
  await drag(table, "drop", data);
  await settle();
  assert.deepEqual(calls("sftp_transfer").map((c) => c.items.map((i) => i.src)), [["/srv/a.txt"]]);
  await v.unmount();
});

test("files and links dropped on the window do not replace TAC", async () => {
  refuseForeignDrops(window);
  const v = await render(h("div", null, h("input"), h("p", { onDrop: (e) => e.preventDefault() })));
  const [div, input, p] = ["div", "input", "p"].map((s) => v.host.querySelector(s));
  const files = dragData({ Files: "" });
  const text = dragData({ "text/plain": "x" });
  for (const [el, data, name] of [[div, files, "drop"], [div, files, "dragover"], [div, text, "drop"], [input, files, "drop"]]) {
    data.dropEffect = "copy";
    assert.equal((await drag(el, name, data)).defaultPrevented, true);
    assert.equal(data.dropEffect, "none");
  }
  assert.equal((await drag(input, "drop", text)).defaultPrevented, false, "text into a field");
  files.dropEffect = "copy";
  await drag(p, "drop", files);
  assert.equal(files.dropEffect, "copy", "TAC's own drops are left alone");
  await v.unmount();
});

test("the paste warning does not have its finger on the trigger", async () => {
  const v = await render(h(DialogHost));
  let a;
  await act(async () => void (a = ui.confirmPaste("ls\u202e\x1b[2J", true)));
  assert.equal(document.activeElement.textContent, "취소");
  assert.equal(v.host.querySelector(".paste-preview").textContent, "ls\ufffd␛[2J");
  await click(document.activeElement);
  assert.equal(await a, false);
  await act(async () => void (a = ui.confirmPaste("a\nb", false)));
  assert.equal(document.activeElement.textContent, "붙여넣기");
  await press("Escape");
  await a;
  await act(async () => void (a = ui.confirmPaste("rm a_b_", false, ["🐱", "\u00a0"])));
  assert.equal(document.activeElement.textContent, "취소", "the command may do something else now");
  assert.match(v.host.querySelector(".form-error").textContent, /🐱, U\+00A0/);
  await press("Escape");
  await a;
  await v.unmount();
});

test("the import preview shows the key file of each session", async () => {
  core.handlers = {
    import_defaults: () => ({ xshell: ["/x"], sshConfig: null }),
    import_scan: () => ({ items: [{ name: "w", host: "h", port: 22, username: "u", auth: "key", keyPath: "/keys/id", group: "", source: "", notes: [] }], warnings: [], source: "" }),
  };
  const v = await render(h(ImportDialog, { onClose() {}, onDone() {} }));
  await settle();
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  assert.match(byText(v.host, ".import-row", "u@h:22").textContent, /키 \/keys\/id/);
  await v.unmount();
});

test("sessions of PuTTY are read without a path, and their encoding goes along", async () => {
  const item = { name: "w", host: "h", port: 22, username: "u", auth: "password", keyPath: null, group: "PuTTY", encoding: "euc-kr", source: "PuTTY", notes: ["문자 인코딩: EUC-KR"] };
  core.handlers = {
    import_defaults: () => ({ xshell: [], sshConfig: null }),
    import_scan: ({ kind }) => ({ items: kind === "putty" ? [item] : [], warnings: ["t: telnet 프로토콜은 지원하지 않습니다"], source: "" }),
    import_apply: () => ({ added: 1, skipped: 0, failed: [] }),
  };
  const v = await render(h(ImportDialog, { onClose() {}, onDone() {} }));
  await settle();
  assert.ok(v.host.querySelector(".modal-foot .primary").disabled, "Xshell needs a folder");
  await click(byText(v.host, ".seg button", "PuTTY"));
  assert.ok(!v.host.querySelector(".modal .field input"), "nothing to fill in");
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  assert.match(byText(v.host, ".import-row", "u@h:22").textContent, /EUC-KR/);
  assert.match(v.host.querySelector("details").textContent, /telnet/);
  await act(async () => v.host.querySelector(".modal").requestSubmit());
  await settle();
  assert.equal(calls("import_apply")[0].items[0].encoding, "euc-kr");
  await v.unmount();
});

test("what the server cannot tell or prevent is decided by the user, not by TAC", async () => {
  let events;
  core.handlers = { sftp_open: (a) => ((events = a.onEvent), { home: "/", start: "/", host: "h", username: "u" }), sftp_list: () => [], local_list: () => [] };
  const dialogs = await render(h(DialogHost));
  const target = { host: "h", port: 22, username: "u", auth: "password", label: "x" };
  const v = await render(h(SftpView, { tabId: "t", target, startPath: null, home: "/", visible: true, onConnected: () => {} }));
  await settle();
  const answer = async (topic, button) => {
    core.calls.length = 0;
    await act(async () => void events.onmessage({ type: "question", requestId: "q", topic, path: "/srv/a\u202eb" }));
    // the name comes from the server: it is not part of the sentences
    const [server, path] = [...dialogs.host.querySelectorAll(".about code")].map((e) => e.textContent);
    assert.deepEqual([server, path], ["u@h:22", "/srv/a\ufffdb"]);
    assert.ok(!dialogs.host.querySelector("p.pre").textContent.includes("/srv"));
    // it can come while the user is still clicking something else
    assert.ok([...dialogs.host.querySelectorAll(".modal-foot button")].every((b) => b.textContent === "취소" || b.disabled));
    assert.equal(document.activeElement.textContent, "취소");
    await settle(650);
    await click(byText(dialogs.host, ".modal-foot button", button));
    await settle();
    assert.equal(calls("question_answer").length, 1);
    return calls("question_answer")[0].answer;
  };
  assert.equal(await answer("folder", "계속"), "go");
  assert.equal(await answer("folder", "취소"), "");
  assert.equal(await answer("folderUnknown", "계속"), "go");
  assert.equal(await answer("folderUnknown", "취소"), "");
  assert.equal(await answer("acl", "권한 지키며 덮어쓰기"), "keep");
  assert.equal(await answer("acl", "새 파일로 바꾸기"), "replace");
  assert.equal(await answer("acl", "취소"), "");
  assert.equal(await ui.question({ requestId: "q", topic: "something new", path: "/x" }, "u@h"), "", "an unknown question is never answered with yes");
  // cancelled on the server's side: the question goes away, and only this one
  core.calls.length = 0;
  await act(async () => {
    events.onmessage({ type: "question", requestId: "1", topic: "folder", path: "/one" });
    events.onmessage({ type: "question", requestId: "2", topic: "acl", path: "/two" });
    events.onmessage({ type: "questionOver", requestId: "1" });
  });
  await settle();
  assert.equal(dialogs.host.querySelectorAll(".about code")[1].textContent, "/two");
  assert.deepEqual(calls("question_answer"), [{ requestId: "1", answer: "" }]);
  await act(async () => events.onmessage({ type: "questionOver", requestId: "2" }));
  await settle();
  assert.ok(!dialogs.host.querySelector(".modal"));
  await v.unmount();
  await dialogs.unmount();
});
