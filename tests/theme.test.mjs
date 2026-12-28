import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, beforeEach, test } from "node:test";
import { core, load, stop, tick } from "./harness.mjs";

const { terminalThemes, loadSettings, updateSettings, defaults } = await load("settings.ts");
after(stop);
beforeEach(() => {
  core.calls.length = 0;
  core.handlers = {};
});

const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
const lum = (hex) => {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
};
export const ratio = (a, b) => {
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
};
const tokens = (name) => {
  const block = css.match(new RegExp(`:root\\[data-theme="${name}"\\] \\{([^}]*)\\}`))[1];
  return Object.fromEntries([...block.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
};
const ANSI = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white", "brightBlack", "brightRed", "brightGreen", "brightYellow", "brightBlue", "brightMagenta", "brightCyan", "brightWhite"];

test("white terminal: foreground and all 16 colours read on its background (4.5:1)", () => {
  const t = terminalThemes.white;
  assert.notEqual(t.background.toLowerCase(), "#ffffff", "D17: not a pure white screen");
  const bad = ["foreground", ...ANSI].map((k) => [k, ratio(t[k], t.background)]).filter(([, r]) => r < 4.5);
  assert.deepEqual(bad, []);
  assert.ok(ratio(t.cursor, t.background) >= 3, "the cursor can be seen");
});

test("the 16 colours of white are all different, so a program's colours stay apart", () => {
  const t = terminalThemes.white;
  assert.equal(new Set(ANSI.map((k) => t[k].toLowerCase())).size, ANSI.length - 1, "only brightBlack and white may share a colour");
});

test("white window: text and signal colours read on every surface they are drawn on (4.5:1)", () => {
  const w = tokens("white");
  const surfaces = ["bg", "bg-term", "panel", "panel-2", "hover"];
  const bad = [];
  for (const s of surfaces) for (const f of ["text", "muted", "accent", "ok", "warn", "danger"]) if (ratio(w[f], w[s]) < 4.5) bad.push(`${f} on ${s}: ${ratio(w[f], w[s]).toFixed(2)}`);
  if (ratio(w["accent-ink"], w.accent) < 4.5) bad.push("accent-ink on accent");
  assert.deepEqual(bad, []);
  assert.equal(w["bg"] === "#ffffff" || w["panel"] === "#ffffff" || w["bg-term"] === "#ffffff", false);
  assert.match(css.match(/:root\[data-theme="white"\] \{[^}]*\}/)[0], /color-scheme: light;/, "native scrollbars and inputs follow");
});

test("the text on a red (delete, replace-the-key) button reads in all three themes", () => {
  for (const n of ["black", "dracula", "white"]) {
    const t = tokens(n);
    assert.ok(ratio(t["danger-ink"], t.danger) >= 4.5, `${n}: ${ratio(t["danger-ink"], t.danger).toFixed(2)}`);
  }
  assert.match(css, /\.btn\.danger \{[^}]*color: var\(--danger-ink\)/);
});

test("white sets every colour the other two themes set", () => {
  const keys = (n) => Object.keys(tokens(n)).sort();
  assert.deepEqual(keys("white"), keys("dracula"));
  assert.deepEqual(keys("dracula"), keys("black"));
});

test("the terminal's own contrast floor is on for white only", () => {
  const src = readFileSync(new URL("../src/terminal.ts", import.meta.url), "utf8");
  assert.equal([...src.matchAll(/minimumContrastRatio(: |\s=\s)s\.theme === "white" \? 4\.5 : 1/g)].length, 2, "set when the terminal is made and when settings change");
});

test("the default is still black", () => {
  assert.equal(defaults.theme, "black");
});

test("white is kept across a restart; an old or unknown name still becomes the default", async () => {
  for (const [saved, want] of [["white", "white"], ["dracula", "dracula"], ["black", "black"], ["light", "black"], ["dark", "black"], ["nonsense", "black"]]) {
    core.handlers.settings_get = () => JSON.stringify({ theme: saved });
    assert.equal((await loadSettings()).theme, want, saved);
  }
  core.handlers.settings_get = () => null;
  assert.equal((await loadSettings()).theme, "black", "nothing saved yet");
});

test("choosing white is written to the settings store", async () => {
  core.handlers.settings_set = () => {};
  updateSettings({ theme: "white" });
  await tick(400);
  const saved = core.calls.filter((c) => c[0] === "settings_set").map((c) => JSON.parse(c[1].value).theme);
  assert.deepEqual(saved, ["white"]);
  updateSettings({ theme: "black" });
});
