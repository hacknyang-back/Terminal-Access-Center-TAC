// The cat of the toolbar in the window of the real tac.exe: does the mouse go through it, does it stay in its place, and
// what does it look like in the three themes? The rules are in docs/DECISIONS.md D56; tests/cat.test.mjs has the rest.
//
//   node tests/cat-window.mjs --exe src-tauri\target\release\tac.exe --out pictures
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { invoke, openWindow, page, sleep, until } from "./window.mjs";

const arg = (name) => path.resolve(process.argv[process.argv.indexOf(name) + 1]);
const [exe, out] = [arg("--exe"), arg("--out")];
const dir = "C:\\tac-cat";
const front = (pid) => Number(execFileSync("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(import.meta.dirname, "measure", "front.ps1"), "-Id", String(pid)], { encoding: "utf8" }));

fs.mkdirSync(out, { recursive: true });
fs.rmSync(dir, { recursive: true, force: true });
fs.mkdirSync(dir);
fs.copyFileSync(exe, path.join(dir, "tac.exe"));
fs.writeFileSync(path.join(dir, "portable.flag"), "");
openWindow();
front(0);
const app = spawn(path.join(dir, "tac.exe"), { stdio: "ignore" });
try {
  const p = await page();
  await until("the first picture", () => p.run(() => !!document.querySelector("#root")?.childElementCount));
  const look = () =>
    p.run(() => {
      const [layer, bar, quick, sftp] = [".cat-layer", ".toolbar", ".quick", ".tb-btn"].map((s) => document.querySelector(s));
      if (!layer) return null;
      const r = (e) => (({ left, right, top, bottom }) => ({ left, right, top, bottom }))(e.getBoundingClientRect());
      const [cat, box] = [r(layer.children[0]), r(layer.children[1])];
      const at = document.elementFromPoint((cat.left + cat.right) / 2, 18);
      return { pose: layer.dataset.pose, hidden: layer.hidden, cat, box, layer: r(layer), bar: r(bar), quick: r(quick), sftp: r(sftp), through: !layer.contains(at), over: at?.closest(".quick") ? "quick" : at?.className, focus: document.hasFocus(), calm: matchMedia("(prefers-reduced-motion: reduce)").matches };
    });
  const shot = async (name, clip) => fs.writeFileSync(path.join(out, name + ".png"), Buffer.from((await p.send("Page.captureScreenshot", { format: "png", ...(clip && { clip: { ...clip, scale: 2 } }) })).data, "base64"));
  const theme = async (name, more) => {
    await invoke(p, "settings_set", { key: "ui", value: JSON.stringify({ theme: name, ...more }) });
    await p.run(() => void location.reload());
    await sleep(500);
    await until("the toolbar", () => p.run(() => !!document.querySelector(".toolbar")));
    assert.equal(front(app.pid), app.pid);
  };

  const height = [];
  for (const name of ["black", "dracula", "white"]) {
    await theme(name);
    const poses = new Map();
    let clicked = false;
    // until every kind of picture was there: walk, carry, cheer, sit
    for (const end = Date.now() + 240_000; Date.now() < end && !(clicked && ["roam", "walk", "done", "sit"].every((k) => poses.has(k))); await sleep(60)) {
      const s = await look();
      assert.ok(s.focus && !s.calm && !s.hidden, JSON.stringify(s));
      const say = JSON.stringify(s);
      assert.ok(s.through, `it takes the mouse: ${say}`);
      assert.ok(s.cat.left >= s.quick.left - 1 && s.cat.right <= s.sftp.left + 1, `out of its place: ${say}`);
      assert.deepEqual(s.layer, { ...s.bar, bottom: s.bar.bottom - 1 }, "the layer is the toolbar without its line");
      if (!s.pose.startsWith("roam")) assert.ok(s.cat.left >= s.quick.right, `it stops on the box for typing: ${say}`);
      assert.ok(s.box.left >= s.quick.right, `the box: ${say}`);
      height.push(s.bar.bottom - s.bar.top);
      const kind = s.pose.replace(/\d+$/, "");
      if (!poses.has(kind)) {
        poses.set(kind, s);
        await shot(`cat-${name}-${kind}`, { x: s.quick.left + 100, y: 0, width: s.sftp.right - s.quick.left - 100, height: 46 });
      }
      if (s.over === "quick" && s.cat.right < s.quick.right && !clicked) {
        // a click right on the cat, while it is on the box for typing
        const [x, y] = [(s.cat.left + s.cat.right) / 2, 18];
        for (const type of ["mousePressed", "mouseReleased"]) await p.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
        await p.send("Input.insertText", { text: "me@server" });
        assert.equal(await p.run(() => document.activeElement === document.querySelector(".quick input") && document.activeElement.value), "me@server", "the click and the letters go to the box");
        const gone = await until("the cat to leave the box", async () => { const s = await look(); return s.cat.left >= s.quick.right - 1 && s; }, 10);
        assert.ok(gone);
        await shot(`cat-${name}-typing`, { x: s.quick.left, y: 0, width: s.sftp.right - s.quick.left, height: 46 });
        clicked = true;
        await p.run(() => document.querySelector(".quick input").select());
        await p.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Delete", code: "Delete", windowsVirtualKeyCode: 46 });
        await p.run(() => document.activeElement.blur());
      }
    }
    assert.ok(clicked && ["roam", "walk", "done", "sit"].every((k) => poses.has(k)), `${name}: not everything was seen: ${[...poses.keys()]}, clicked ${clicked}`);
    await shot(`window-${name}`);
    console.log(name, [...poses.keys()].join(" "));
  }
  await theme("black", { cat: false });
  assert.equal(await look(), null, "switched off");
  height.push(await p.run(() => document.querySelector(".toolbar").getBoundingClientRect().height));
  assert.equal(new Set(height).size, 1, `the toolbar changes its height: ${[...new Set(height)]}`);
  p.close();
  console.log("all good");
} finally {
  execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" });
}
process.exit(0);
