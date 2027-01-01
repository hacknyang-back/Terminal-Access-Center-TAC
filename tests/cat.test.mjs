import assert from "node:assert/strict";
import fs from "node:fs";
import { after, afterEach, test } from "node:test";
import { act, click, core, createElement as h, load, render as mount, stop, tick, type } from "./harness.mjs";

// jsdom has no layout: a toolbar with the box for typing at 60..460 and 300 px of nothing after it
const PLACE = { quick: [60, 400], "tb-gap": [462, 300] };
for (const [k, i] of [["offsetLeft", 0], ["offsetWidth", 1]])
  Object.defineProperty(window.HTMLElement.prototype, k, { configurable: true, get() { return PLACE[this.className]?.[i] ?? 0; } });

const watching = new Set();
globalThis.ResizeObserver = class {
  constructor(f) { this.f = f; }
  observe() { watching.add(this.f); }
  disconnect() { watching.delete(this.f); }
};
/** the timers that the cat waits for right now */
const timers = new Set();
const [set, clear] = [window.setTimeout.bind(window), window.clearTimeout.bind(window)];
window.setTimeout = (f, ms, ...a) => {
  const mine = new Error().stack.includes("roamingCat");
  const id = set(() => { timers.delete(id); f(...a); }, ms);
  if (mine) timers.add(id);
  return id;
};
window.clearTimeout = (id) => { timers.delete(id); clear(id); };

const { CatLayer } = await load("CatLayer.tsx");
const { RoamingCat, CELL } = await load("roamingCat.ts");
const { App } = await load("App.tsx");
const { setRunning } = await load("transfers.ts");
const { defaults, loadSettings, getSettings, updateSettings } = await load("settings.ts");
after(stop);
Math.random = () => 0.9; // it walks far, and does not stop after two steps by chance

const open = new Set();
async function render(el) {
  const v = await mount(el);
  open.add(v);
  return { ...v, unmount: () => (open.delete(v), v.unmount()) };
}
// a test that failed must not disturb the next one
afterEach(async () => {
  for (const v of open) await v.unmount();
  open.clear();
  for (const id of ["other", "bad"]) setRunning(id, 0);
  Object.assign(PLACE, { quick: [60, 400], "tb-gap": [462, 300] });
  delete window.matchMedia;
  focused = true;
});
const read = (f) => fs.readFileSync(new URL("../src/" + f, import.meta.url), "utf8");
const xOf = (e) => Number(/translateX\((-?\d+)px/.exec(e.style.transform)[1]);
let focused = true;
document.hasFocus = () => focused;
const wait = (ms) => act(() => tick(ms));
const show = (tabId = "t") => render(h("header", null, h("form", { className: "quick" }, h("input")), h("div", { className: "tb-gap" }), h(CatLayer, { tabId })));
const cat = (v) => v.host.querySelector(".cat-layer");
/** the poses that are drawn within `ms` */
async function poses(v, ms) {
  const seen = [];
  const o = new window.MutationObserver(() => seen.push(cat(v).dataset.pose));
  o.observe(cat(v), { attributes: true, attributeFilter: ["data-pose"] });
  await wait(ms);
  o.disconnect();
  return seen;
}

test("it walks by itself", async () => {
  const v = await show();
  assert.ok((await poses(v, 600)).filter((p) => p.startsWith("roam")).length >= 4);
  await v.unmount();
});

test("next to a real transfer it sits, and goes on afterwards", async () => {
  const v = await show();
  await wait(250);
  await act(async () => setRunning("other", 1));
  assert.equal(cat(v).dataset.pose, "sit");
  assert.equal(timers.size, 0);
  assert.deepEqual(await poses(v, 500), []);
  await act(async () => setRunning("other", 0));
  assert.ok((await poses(v, 500)).length > 2);
  await v.unmount();
});

test("a failed transfer: it sits while that tab is in front, not in the others", async () => {
  setRunning("bad", 0, 1);
  const front = await show("bad");
  assert.deepEqual([cat(front).dataset.pose, await poses(front, 400), timers.size], ["sit", [], 0]);
  await front.unmount();
  const other = await show("t");
  assert.ok((await poses(other, 400)).length > 2);
  await other.unmount();
  setRunning("bad", 0);
});

test("another window in front: nothing is drawn, and no timer is left", async () => {
  const v = await show();
  await wait(250);
  focused = false;
  await act(async () => window.dispatchEvent(new window.Event("blur")));
  assert.equal(cat(v).dataset.pose, "sit");
  assert.equal(timers.size, 0);
  assert.deepEqual(await poses(v, 500), []);
  focused = true;
  await act(async () => window.dispatchEvent(new window.Event("focus")));
  assert.ok((await poses(v, 500)).length > 2);
  await v.unmount();
});

test("someone types: it leaves the box and does not come back while something is in it", async () => {
  const v = await show();
  const x = () => Number(/translateX\((-?\d+)px/.exec(cat(v).firstChild.style.transform)[1]);
  await wait(150);
  assert.ok(x() < 462);
  const input = v.host.querySelector("input");
  await act(async () => {
    input.value = "u@h";
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  await wait(2600);
  assert.ok(x() >= 462, String(x()));
  await v.unmount();
});

test("no place: it is hidden and stands still", async () => {
  PLACE["tb-gap"][1] = 40;
  const v = await show();
  assert.equal(cat(v).hidden, true);
  assert.equal(timers.size, 0);
  assert.deepEqual(await poses(v, 400), []);
  await v.unmount();
  PLACE["tb-gap"][1] = 300;
});

test("it says nothing, takes no click, and is on for people who had TAC before", async () => {
  const v = await show();
  assert.equal(cat(v).getAttribute("aria-hidden"), "true");
  assert.match(read("styles.css"), /\.cat-layer \{[^}]*pointer-events: none/);
  assert.equal(cat(v).querySelector("button, input, a, [tabindex]"), null);
  assert.doesNotMatch(cat(v).textContent, /[%\d]|완료/);
  assert.equal(defaults.cat, true);
  await v.unmount();
});

test("visibility and motion preference changes stop and resume a single timer", async () => {
  const motion = new window.EventTarget();
  window.matchMedia = () => motion;
  const v = await show();
  try {
    for (const hidden of [true, false]) {
      Object.defineProperty(document, "hidden", { value: hidden, configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
      assert.equal(timers.size, hidden ? 0 : 1);
    }
    for (const reduced of [true, false]) {
      motion.matches = reduced;
      motion.dispatchEvent(new Event("change"));
      assert.equal(timers.size, reduced ? 0 : 1);
    }
    await v.unmount();
    motion.dispatchEvent(new Event("change"));
    document.dispatchEvent(new Event("visibilitychange"));
    assert.equal(timers.size, 0);
  } finally {
    delete document.hidden;
  }
});

test("Windows asks for less movement: it only sits", async () => {
  window.matchMedia = (q) => ({ matches: q === "(prefers-reduced-motion: reduce)" });
  const v = await show();
  assert.deepEqual([cat(v).dataset.pose, await poses(v, 400), timers.size], ["sit", [], 0]);
  delete window.matchMedia;
  await v.unmount();
});

test("a click into the empty box is enough: it leaves, one step every 0.1 s however fast someone types", async () => {
  const v = await show();
  const input = v.host.querySelector("input");
  await wait(150);
  assert.ok(xOf(cat(v).firstChild) < 462);
  await act(async () => input.focus());
  const seen = poses(v, 400);
  for (let i = 0; i < 20; i++) await act(async () => input.dispatchEvent(new window.Event("input", { bubbles: true })));
  assert.ok((await seen).length <= 6, "typing does not make it draw more often");
  assert.equal(document.activeElement, input, "the keyboard stays where it was");
  await wait(2200);
  assert.ok(xOf(cat(v).firstChild) >= 462);
  await v.unmount();
});

test("a bigger window: a cat that sits is not left on the box for typing", async () => {
  const v = await show();
  await wait(150);
  await act(async () => setRunning("other", 1)); // sits at the left end of its place
  assert.equal(xOf(cat(v).firstChild), 462);
  PLACE.quick[1] = 560;
  PLACE["tb-gap"] = [622, 400];
  await act(async () => watching.forEach((f) => f()));
  assert.equal(xOf(cat(v).firstChild), 622);
  PLACE.quick[1] = 400;
  PLACE["tb-gap"] = [462, 300];
  setRunning("other", 0);
  await v.unmount();
  assert.deepEqual([watching.size, timers.size], [0, 0], "nothing is left when it is gone");
});

test("hours of its life, with a window that changes and someone who types", () => {
  const [set, random] = [window.setTimeout, Math.random];
  let [seed, now, next, waiting] = [7, 0, null, 0];
  Math.random = () => (seed = (seed * 48271) % 2147483647) / 2147483647;
  window.setTimeout = (f, ms) => (assert.equal(waiting++, 0, "two timers"), (next = [f, now + ms]), 1);
  const stopTimer = window.clearTimeout;
  window.clearTimeout = () => void ([next, waiting] = [null, 0]);
  try {
    const layer = document.createElement("div");
    layer.innerHTML = "<i></i><i></i><i></i>";
    const [body, box] = layer.children;
    const c = new RoamingCat(layer);
    let place = { left: 60, free: 462, right: 462 + 300 - CELL };
    const count = {};
    let [last, sat] = [-100, false];
    const look = (moved) => {
      const [pose, x, b] = [layer.dataset.pose, xOf(body), xOf(box)];
      count[pose] = (count[pose] ?? 0) + 1;
      assert.ok(x <= place.right + 1, `${pose} at ${x}, over the buttons`);
      if (!pose.startsWith("roam")) assert.ok(x >= place.free - 1, `${pose} at ${x}, on the box for typing`);
      assert.ok(b >= place.free - 1 && b <= place.right + 1, `the box at ${b}`);
      if (moved && /^(roam|walk)/.test(pose)) assert.ok(now - last > 99.9, "more often than every 0.1 s");
      last = now;
      if (pose.startsWith("sit")) sat = true;
      if (pose.startsWith("done")) assert.ok(sat, "a cheer right after a pause");
    };
    c.fit(place);
    c.start();
    for (let i = 0; i < 60_000; i++) {
      const [f, at] = next;
      [next, waiting, now] = [null, 0, at];
      f();
      look(true);
      if (i % 97 === 0) {
        const free = 300 + Math.round(Math.random() * 300);
        const typing = Math.random() < 0.3;
        place = { left: typing ? free : 60, free, right: free + 60 + Math.round(Math.random() * 500) };
        c.fit(place);
        c.makeRoom();
        if (!typing) look(false);
      }
      if (i % 1009 === 0) {
        c.stay();
        assert.equal(next, null);
        look(false);
        sat = false;
        c.start();
      }
    }
    for (const k of ["roam0", "walk0", "done0", "sit", "sit2", "nap0", "look"]) assert.ok(count[k] > 20, `${k}: ${count[k]}`);
    assert.ok(now > 2 * 3600_000, `${now} ms`);
    c.end();
    assert.equal(next, null);
  } finally {
    [window.setTimeout, window.clearTimeout, Math.random] = [set, stopTimer, random];
  }
});

test("it draws with timers only, stays inside the toolbar, and the toolbar is as high as before", () => {
  const code = read("roamingCat.ts") + read("CatLayer.tsx");
  assert.doesNotMatch(code, /requestAnimationFrame|setInterval|\.animate\(|\.focus\(/);
  const css = read("styles.css");
  const rules = [...css.matchAll(/\.cat[\w-]*[^{}]*\{[^}]*\}/g)].map((m) => m[0]).join("\n");
  assert.match(rules, /\.cat-layer \{[^}]*inset: 0;[^}]*overflow: hidden/);
  assert.doesNotMatch(rules, /animation|transition/);
  assert.match(css, /\n\.toolbar \{[^}]*position: relative;[^}]*height: 36px/);
});

test("lecture mode and the setting take it away with its timer; the other settings stay as they were", async () => {
  const saved = { theme: "white", fontSize: 17, sidebarVisible: false, restoreWorkspace: false };
  core.handlers = {
    app_info: () => ({ version: "1.7.1", portable: false, secretsSupported: true, platform: "windows", home: "C:/x" }),
    settings_get: ({ key }) => (key === "ui" ? JSON.stringify(saved) : null),
    sessions_list: () => ({ sessions: [], groups: [] }),
    ssh_open: ({ req }) => ({ host: req.host, port: 22, username: "u" }),
    local_list: () => [],
    known_hosts_list: () => [],
  };
  assert.deepEqual(await loadSettings(), { ...defaults, ...saved }, "the settings of 1.6.0, and the cat");
  const v = await render(h(App));
  await wait(60);
  assert.deepEqual([!!cat(v), timers.size], [true, 1]);
  await type(v.host.querySelector(".quick input"), "u@h");
  await act(async () => v.host.querySelector(".quick").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })));
  await wait(60);
  const lecture = () => act(async () => document.body.dispatchEvent(new window.KeyboardEvent("keydown", { code: "KeyM", key: "M", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true })));
  await lecture();
  await wait(60);
  // On failure, printing a jsdom element can exhaust the heap walking the React tree.
  assert.deepEqual([cat(v) === null, timers.size], [true, 0], "lecture mode");
  await lecture();
  await wait(60);
  assert.deepEqual([!!cat(v), timers.size], [true, 1], "back again");
  await click(v.host.querySelector('[title="설정"]'));
  const check = [...v.host.querySelectorAll(".modal label")].find((l) => l.textContent.includes("도구 줄에서 돌아다니는 액세스 보기")).querySelector("input");
  assert.equal(check.checked, true);
  await click(check);
  assert.deepEqual([cat(v) === null, timers.size, getSettings().cat], [true, 0, false], "the setting");
  await v.unmount();
  updateSettings({ ...defaults });
});
