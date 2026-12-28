import assert from "node:assert/strict";
import fs from "node:fs";
import { after, test } from "node:test";
import { act, createElement as h, load, render, stop, tick } from "./harness.mjs";

// jsdom has no layout: a toolbar with the box for typing at 60..460 and 300 px of nothing after it
const PLACE = { quick: [60, 400], "tb-gap": [462, 300] };
for (const [k, i] of [["offsetLeft", 0], ["offsetWidth", 1]])
  Object.defineProperty(window.HTMLElement.prototype, k, { configurable: true, get() { return PLACE[this.className]?.[i] ?? 0; } });

const { CatLayer } = await load("CatLayer.tsx");
const { setRunning } = await load("transfers.ts");
const { defaults } = await load("settings.ts");
after(stop);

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
  assert.deepEqual(await poses(v, 500), []);
  await act(async () => setRunning("other", 0));
  assert.ok((await poses(v, 500)).length > 2);
  await v.unmount();
});

test("a failed transfer: it sits while that tab is in front, not in the others", async () => {
  setRunning("bad", 0, 1);
  const front = await show("bad");
  assert.deepEqual([cat(front).dataset.pose, await poses(front, 400)], ["sit", []]);
  await front.unmount();
  const other = await show("t");
  assert.ok((await poses(other, 400)).length > 2);
  await other.unmount();
  setRunning("bad", 0);
});

test("another window in front: nothing is drawn", async () => {
  const v = await show();
  await wait(250);
  focused = false;
  await act(async () => window.dispatchEvent(new window.Event("blur")));
  assert.equal(cat(v).dataset.pose, "sit");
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
  assert.deepEqual(await poses(v, 400), []);
  await v.unmount();
  PLACE["tb-gap"][1] = 300;
});

test("it says nothing, takes no click, and is on for people who had TAC before", async () => {
  const v = await show();
  assert.equal(cat(v).getAttribute("aria-hidden"), "true");
  assert.match(fs.readFileSync(new URL("../src/styles.css", import.meta.url), "utf8"), /\.cat-layer \{[^}]*pointer-events: none/);
  assert.equal(defaults.cat, true);
  await v.unmount();
});
