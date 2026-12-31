import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { core, deferred, load, stop, tick } from "./harness.mjs";

const { PaneController, composed, withoutPasteMarks } = await load("terminal.ts");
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
  p.select(true);
  return { p, log };
}
const calls = (cmd) => core.calls.filter((c) => c[0] === cmd).map((c) => c[1]);

test("closing a focused pane stops cursor blinking and pending resize before disposal", async () => {
  const { p } = pane();
  await p.connect();
  p.term.resizeTo(100, 36);
  let paused = false;
  p.term.dispose = () => { paused = p.term.blurred; };
  p.dispose();
  await tick(100);
  assert.deepEqual([!!paused, calls("ssh_resize").length], [true, 0]);
});

test("only a changed working directory needs a status bar update", () => {
  const { p, log } = pane();
  for (let i = 0; i < 40; i++) p.term.on.title("build " + i);
  assert.equal(log.changes, 0);
  p.term.on.title("user@host: /tmp");
  p.term.on[7]("file://host/tmp");
  p.term.on[7]("file://host/" + encodeURIComponent("작업"));
  assert.deepEqual([p.cwd, log.changes], ["/작업", 2]);
  p.dispose();
});

test("sidebar dragging leaves terminal options alone and defers layout to ResizeObserver", () => {
  const old = getSettings();
  const { p } = pane();
  let fits = 0, options = 0;
  p.refit = () => fits++;
  p.term.options = new Proxy(p.term.options, {
    set(o, name, value) { options++; return Reflect.set(o, name, value); },
  });
  try {
    for (let i = 0; i < 100; i++) updateSettings({ sidebarWidth: 240 + i });
    assert.deepEqual([fits, options], [0, 0]);
    updateSettings({ fontSize: old.fontSize + 1 });
    assert.deepEqual([fits, p.term.options.fontSize], [1, old.fontSize + 1]);
    updateSettings({ scrollback: 3000 });
    assert.equal(p.term.options.scrollback, 3000);
  } finally {
    p.dispose();
    updateSettings(old);
  }
});

test("quick switches do not create a GPU context or resize a PTY with its opening dimensions", async () => {
  const { p } = pane();
  document.body.append(p.el);
  let width = 700;
  Object.defineProperties(p.el, { clientWidth: { get: () => width }, clientHeight: { value: 480 } });
  try {
    p.fit.fit = () => p.term.resizeTo(100, 32);
    await p.connect();
    assert.equal(calls("ssh_open")[0].cols, 100);
    assert.equal(!!p.webgl, false);
    width = 0;
    p.refit();
    await tick(180);
    assert.equal(!!p.webgl, false);
    assert.equal(calls("ssh_resize").length, 0);
    width = 720;
    p.refit();
    p.dispose();
    await tick(180);
    assert.equal(!!p.webgl, false);
  } finally {
    p.dispose();
  }
});

test("restoring hidden terminals and cycling 30 tabs keeps a bounded number of GPU renderers", async () => {
  const tabs = Array.from({ length: 30 }, () => pane().p);
  let active = -1;
  try {
    for (const [i, p] of tabs.entries()) {
      document.body.append(p.el);
      Object.defineProperties(p.el, {
        clientWidth: { get: () => i === active ? 720 : 0 },
        clientHeight: { get: () => i === active ? 480 : 0 },
      });
      p.refit();
    }
    assert.equal(tabs.filter((p) => p.webgl).length, 0);
    for (const i of [...tabs.keys(), 0]) {
      const old = tabs[active];
      active = i;
      old?.refit();
      tabs[i].refit();
      await tick(160);
      assert.ok(tabs[i].webgl);
      assert.ok(tabs.filter((p) => p.webgl).length <= 5);
    }
    assert.ok(tabs.at(-1).webgl, "switching back immediately keeps the previous renderer warm");
    assert.equal(calls("ssh_close").length, 0);
    updateSettings({ gpuRenderer: false });
    assert.ok(tabs.every((p) => !p.webgl));
    updateSettings({ gpuRenderer: true });
    await tick(160);
    assert.equal(tabs.filter((p) => p.webgl).length, 1);
  } finally {
    tabs.forEach((p) => p.dispose());
  }
});

test("a closed pane accepts no more input, directory or connection events", async () => {
  const { p, log } = pane();
  await p.connect();
  const { onEvent } = calls("ssh_open")[0];
  p.dispose();
  const before = [p.term.written, log.changes];
  await onEvent.onmessage({ type: "banner", message: "late" });
  p.term.on.data("late");
  p.term.on.title("u@h: /old");
  assert.deepEqual([p.term.written, log.changes, calls("ssh_write").length], [...before, 0]);
});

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

/** Random numbers that are the same every time for the same seed. */
const dice = (seed) => () => ((seed = (Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5) | 0) >>> 0) / 2 ** 32;

test("whatever is typed whenever: nothing is lost, doubled or out of order", async () => {
  const { InputQueue } = await load("inputQueue.ts");
  const count = { whole: 0, broken: 0 };
  await Promise.all(
    Array.from({ length: 400 }, async (_, seed) => {
      const r = dice(seed + 1);
      const breaks = seed % 2 ? Math.floor(r() * 12) : Infinity; // the call with this number fails, and the next ones may work
      let typed = "", got = "", open = 0, call = 0, kept = 0, lost = null, back = null;
      const q = new InputQueue(async (data) => {
        assert.equal(++open, 1, `seed ${seed}: two writes under way at once`);
        assert.notEqual(data, "", `seed ${seed}: an empty write`);
        if (r() < 0.7) await tick(r() * 4);
        open--;
        if (call++ === breaks) {
          [kept, lost] = [got.length, typed.length]; // all that was typed until now goes with it
          setTimeout(() => (back = typed.length)); // and what is typed from then on arrives again
          throw new Error("closed");
        }
        got += data;
      });
      for (let i = 0; i < 60; i++) {
        const text = `<${i}>` + "한글\x03\r\x1b[A😀".slice(0, 1 + Math.floor(r() * 9));
        typed += text;
        q.push(text);
        if (r() < 0.4) await tick(r() * 3);
      }
      // until it has sent everything, not for some time: on a busy machine no time is long enough
      for (const end = Date.now() + 20_000; q.busy && Date.now() < end; ) await tick(5);
      await tick(5);
      assert.deepEqual([q.busy, open], [false, 0], `seed ${seed}: it never ends`);
      if (lost === null) {
        count.whole++;
        assert.equal(got, typed, `seed ${seed}`);
      } else {
        count.broken++;
        assert.equal(got.slice(0, kept), typed.slice(0, kept), `seed ${seed}: before it broke`);
        const gap = typed.length - got.length; // so long is the only one
        assert.equal(got.slice(kept), typed.slice(kept + gap), `seed ${seed}: one gap where it broke, not two`);
        assert.ok(kept + gap >= lost && kept + gap <= back, `seed ${seed}: gap up to ${kept + gap}, broken between ${lost} and ${back}`);
      }
    }),
  );
  assert.ok(count.whole >= 200 && count.broken > 100, JSON.stringify(count));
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

test("a password that was not stored is told, even if the shell ends at once", async () => {
  const { p } = pane();
  let shown = [];
  const off = ui.onToasts((t) => (shown = t.map((x) => x.text)));
  core.handlers.ssh_open = async ({ onEvent }) => {
    onEvent.onmessage({ type: "closed", reason: "셸이 종료되었습니다", exitStatus: 1 });
    return { host: "h", port: 22, username: "u", warning: "비밀번호를 저장하지 못했습니다: 이유" };
  };
  await p.connect();
  off();
  assert.ok(shown.some((t) => t.includes("저장하지 못했습니다")), String(shown));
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

// ---------------------------------------------------------------- paste

test("an old connection cannot paste into a new one or overwrite its state", async () => {
  const { p } = pane();
  await p.connect();
  const closing = deferred(), reading = deferred();
  core.handlers.ssh_close = () => closing.promise;
  core.handlers.readText = () => reading.promise;
  const paste = p.pasteFromClipboard();
  const close = p.disconnect();
  await p.connect();
  closing.resolve();
  await close;
  reading.resolve("old");
  await paste;
  assert.deepEqual([p.term.pasted, p.status], [undefined, "connected"]);
  p.dispose();
});

test("selection copy and right click use only the mock clipboard", async () => {
  const { p } = pane();
  let text;
  core.handlers.writeText = (s) => { text = s; };
  core.handlers.readText = () => text;
  p.term.hasSelection = () => true;
  p.term.getSelection = () => "한글!🐱";
  p.term.on.selection();
  p.el.dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true }));
  await tick();
  assert.equal(p.term.pasted, "한글!🐱");
  p.dispose();
});

/** Pastes `text`; `answer` is the user's answer if TAC asks. Returns what reached the terminal and whether TAC asked. */
async function paste(text, answer = false, target = {}) {
  const { p } = pane(target);
  let asked = null;
  const off = ui.onDialogs((stack) => stack[0] && ((asked = stack[0]), ui.popDialog(stack[0]), stack[0].resolve(answer)));
  await p.paste(text);
  off();
  return { got: p.term.pasted, asked };
}

test("one copied line does not run by itself because a line break came with it", async () => {
  for (const end of ["\n", "\r\n", "\r", "\n\n"]) {
    const r = await paste("rm -rf build" + end);
    assert.deepEqual(r, { got: "rm -rf build", asked: null });
  }
  assert.equal((await paste("\n")).got, undefined);
  const many = await paste("a\nb\n", true);
  assert.equal(many.asked.dangerous, false);
  assert.equal(many.got, "a\nb\n", "several lines are asked about and then pasted as they are");
});

test("who switched the question off gets the text as it is", async () => {
  updateSettings({ confirmMultilinePaste: false });
  assert.deepEqual(await paste("a\nb\n"), { got: "a\nb\n", asked: null });
  assert.deepEqual(await paste("a\n"), { got: "a\n", asked: null });
  updateSettings({ confirmMultilinePaste: true });
});

test("pasted text cannot end the paste itself and go on as typed keys", async () => {
  for (const text of ["ls\x1b[201~rm x", "ls\x9b201~rm x", "ls\x1b[20\x1b[201~1~rm x", "\x1b[200~lsrm x"]) {
    const r = await paste(text, true);
    assert.equal(r.asked?.dangerous, true);
    assert.equal(r.got, "lsrm x", JSON.stringify(text));
    assert.equal((await paste(text, false)).got, undefined);
  }
});

test("text that reads differently from what it is gets the warning", async () => {
  assert.equal((await paste("ls \u202egnp.x")).asked.dangerous, true);
  assert.equal((await paste("rm a\u3164")).asked.dangerous, true, "a character that cannot be seen");
  assert.equal((await paste("echo 안녕 \t é 🐱")).asked, null);
});

test("a paste shows what a server with EUC-KR will really get", async () => {
  core.handlers.paste_preview = ({ text, encoding }) => {
    assert.equal(encoding, "euc-kr");
    return [text.replaceAll("🐱", "_"), text.includes("🐱") ? ["🐱"] : []];
  };
  const korean = (text, answer) => paste(text, answer, { sessionEncoding: "euc-kr" });
  const r = await korean("rm 보고서🐱", true);
  assert.deepEqual([r.got, r.asked.text, r.asked.missing], ["rm 보고서_", "rm 보고서_", ["🐱"]]);
  assert.equal((await korean("rm 보고서🐱", false)).got, undefined);
  // as macOS writes it
  assert.deepEqual(await korean("rm 한글.txt 漢".normalize("NFD")), { got: "rm 한글.txt 漢", asked: null });
  assert.deepEqual(await paste("rm 보고서🐱"), { got: "rm 보고서🐱", asked: null });
  // typed or dropped in some other way
  const { p } = pane({ encoding: "euc-kr" });
  core.handlers.ssh_open = () => ({ host: "h", port: 22, username: "u", encoding: "euc-kr" });
  await p.connect();
  p.term.on.data("한".normalize("NFD"));
  await tick(5);
  assert.equal(calls("ssh_write").at(-1).data, "한");
  // Hanja that EUC-KR has twice, and other characters of it that NFC would exchange: whatever the server can write stays
  // what it is, or "rm" would meet another file
  const decoder = new TextDecoder("euc-kr");
  let all = "";
  for (let a = 0x81; a < 0xff; a++) for (let b = 0x41; b < 0xff; b++) all += decoder.decode(new Uint8Array([a, b])).replace(/\ufffd.?/, "");
  assert.ok(all.length > 8000 && all.includes("\uf9e1") && all.normalize("NFC") !== all, `${all.length}`);
  core.handlers.paste_preview = ({ text }) => [text, []];
  assert.ok((await korean(all, true)).got === all);
  p.term.on.data(all);
  await tick(5);
  assert.ok(calls("ssh_write").at(-1).data === all);
});

test("putting Korean together exchanges no character for another, least of all for one that a shell acts on", () => {
  for (let i = 0x80; i <= 0x10ffff; i++) {
    const c = String.fromCodePoint(i);
    if (composed(c) !== c) assert.fail(`U+${i.toString(16)}`);
  }
  assert.equal(composed("ls a\u037e \u1fefid\u1fef \u212a"), "ls a\u037e \u1fefid\u1fef \u212a");
  const mac = (s) => s.normalize("NFD");
  assert.equal(composed(mac("한글 파일 똠방각하.txt é が")), "한글 파일 똠방각하.txt é が");
  const accents = "a" + "\u0301\u0323".repeat(100_000);
  const start = Date.now();
  assert.equal(composed(accents).length, accents.length - 1);
  assert.ok(Date.now() - start < 3000, "an endless row of accents freezes the window");
  assert.equal(composed(mac("한") + "\uf9e1\u037e" + mac("글")), "한\uf9e1\u037e글");
});

test("a paste is shown again if the connection comes up with another encoding meanwhile", async () => {
  core.handlers.paste_preview = ({ text }) => [text.replaceAll("🐱", "_"), text.includes("🐱") ? ["🐱"] : []];
  core.handlers.ssh_open = () => ({ host: "h", port: 22, username: "u", encoding: "euc-kr" });
  const { p } = pane();
  const shown = [];
  const off = ui.onDialogs(async (stack) => {
    const d = stack[0];
    if (!d) return;
    shown.push(d.text);
    ui.popDialog(d);
    if (shown.length === 1) await p.connect();
    d.resolve(true);
  });
  await p.paste("cd /srv\nrm 보고서🐱\n");
  off();
  assert.deepEqual([shown, p.term.pasted], [["cd /srv\nrm 보고서🐱\n", "cd /srv\nrm 보고서_\n"], "cd /srv\nrm 보고서_\n"]);
});

test("a click that an old program could not understand is not sent as another one", async () => {
  const { p } = pane();
  await p.connect();
  p.term.on.binary("\x1b[M !!");
  p.term.on.binary("\x1b[M \xa0!");
  await tick(5);
  assert.deepEqual(calls("ssh_write").map((c) => c.data), ["\x1b[M !!"]);
});

test("links made by the server do not open anything", () => {
  const { p } = pane();
  assert.equal(p.term.options.linkHandler.activate({}, "https://example.com"), undefined);
});

test("the browser's own paste is asked about like any other", async () => {
  const { p } = pane();
  let asked = null;
  const off = ui.onDialogs((stack) => stack[0] && ((asked = stack[0]), ui.popDialog(stack[0]), stack[0].resolve(false)));
  const e = new window.Event("paste", { bubbles: true, cancelable: true });
  e.clipboardData = { getData: () => "a\x1b[201~\rrm -rf x\r" };
  const inner = p.el.appendChild(document.createElement("textarea"));
  let reached = false;
  inner.addEventListener("paste", () => (reached = true));
  inner.dispatchEvent(e);
  await tick(5);
  off();
  assert.deepEqual([asked?.dangerous, e.defaultPrevented, reached, p.term.pasted], [true, true, false, undefined]);
});

test("a huge made-up text does not freeze the window", () => {
  const t = performance.now();
  const n = 100_000;
  assert.equal(withoutPasteMarks("\x1b[20".repeat(n) + "1~".repeat(n)), "");
  assert.equal(withoutPasteMarks("a~b\x1b[200m~"), "a~b\x1b[200m~", "only the marks go");
  assert.ok(performance.now() - t < 2000);
});

test("a key file on another computer is asked about before it is opened", async () => {
  const { p } = pane({ auth: "key", keyPath: "\\\\evil\\s\\id" });
  core.handlers.ssh_open = ({ req }) => {
    if (!req.allowNetworkKey) throw { code: "NEED_KEY_OK", message: req.keyPath };
    return { host: "h", port: 22, username: "u" };
  };
  let answer = null;
  const texts = [];
  const off = ui.onDialogs((stack) => stack[0] && (texts.push(stack[0].body), ui.popDialog(stack[0]), stack[0].resolve(answer)));
  await p.connect();
  assert.equal(p.status, "disconnected");
  assert.match(texts[0], /evil/);
  answer = "ok";
  await p.connect();
  off();
  assert.equal(p.status, "connected");
});

test("the core hears how much output is on the screen, and only of this connection", async () => {
  const { p } = pane();
  let out;
  core.handlers.ssh_open = (a) => ((out = a), { host: "h", port: 22, username: "u" });
  await p.connect();
  const part = new Uint8Array(100 * 1024).buffer;
  const told = () => calls("ssh_drawn").reduce((sum, c) => sum + c.bytes, 0);
  p.term.stuck = [];
  for (let i = 0; i < 10; i++) out.onData.onmessage(part);
  await tick(5);
  assert.equal(told(), 0, "nothing is drawn yet");
  p.term.stuck.splice(0).forEach((done) => done());
  assert.ok(told() > (1000 - 128) * 1024 && told() <= 1010 * 1024, `${told()}`);
  assert.ok(calls("ssh_drawn").every((c) => c.paneId === p.id && c.attempt === out.attempt));
  assert.ok(calls("ssh_drawn").length <= 8, "not one call for every part");

  // a hidden window takes it on arrival, but not without an end
  core.calls.length = 0;
  Object.defineProperty(document, "hidden", { value: true, configurable: true });
  for (let i = 0; i < 400; i++) out.onData.onmessage(part);
  delete document.hidden;
  assert.ok(told() > 31 * 1024 * 1024 && told() < 33 * 1024 * 1024, `${told()}`);

  // many tiny parts cost as much as a few big ones: the core has to hear of them
  p.term.stuck.splice(0).forEach((done) => done());
  core.calls.length = 0;
  for (let i = 0; i < 1000; i++) out.onData.onmessage(new Uint8Array(1).buffer);
  p.term.stuck.splice(0).forEach((done) => done());
  assert.ok(told() > 800 * 1024, `${told()}`);

  // a terminal that takes no more throws the output away: that must not stop the server for ever
  core.calls.length = 0;
  const write = p.term.write;
  p.term.write = () => {
    throw new Error("write data discarded");
  };
  for (let i = 0; i < 10; i++) out.onData.onmessage(part);
  p.term.write = write;
  assert.ok(told() > 800 * 1024, `${told()}`);
  for (let i = 0; i < 2; i++) out.onData.onmessage(part);

  // what the old connection still had on its way says nothing about the new one
  const [old, done] = [out.attempt, p.term.stuck.splice(0)];
  await p.connect(); // already connected: ends the old one
  assert.notEqual(out.attempt, old);
  core.calls.length = 0;
  done.forEach((d) => d());
  assert.equal(told(), 0);
  p.dispose();
});
