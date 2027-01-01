// Loads the real source files (TypeScript / TSX) through Vite and runs them in jsdom.
// Only the outside world is replaced: Tauri's IPC, the clipboard and xterm.js.
import { fileURLToPath } from "node:url";
import { JSDOM } from "jsdom";
import { createServer } from "vite";

const dom = new JSDOM("<!doctype html><html><body><div id=root></div></body></html>", { pretendToBeVisual: true, url: "http://localhost/" });
const { window } = dom;
for (const k of ["window", "document", "HTMLElement", "HTMLInputElement", "HTMLTextAreaElement", "KeyboardEvent", "MouseEvent", "Event", "Node"])
  globalThis[k] = k === "window" ? window : window[k];
Object.defineProperty(globalThis, "navigator", { value: window.navigator, configurable: true });
globalThis.requestAnimationFrame = window.requestAnimationFrame.bind(window);
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

/** Fake core. `handlers[command](args)` answers an invoke; every call is recorded in `calls`. */
export const core = { handlers: {}, calls: [] };
globalThis.__core = core;

const stubs = {
  "@tauri-apps/api/core": `
    export class Channel { onmessage = () => {}; }
    export async function invoke(cmd, args) {
      globalThis.__core.calls.push([cmd, args]);
      const h = globalThis.__core.handlers[cmd];
      return h ? h(args) : null;
    }`,
  "@tauri-apps/plugin-clipboard-manager": `
    export const readText = async () => globalThis.__core.handlers.readText?.() ?? "";
    export const writeText = async text => globalThis.__core.handlers.writeText?.(text);`,
  "@tauri-apps/plugin-dialog": `export const open = async () => null;`,
  "@xterm/xterm": `
    export class Terminal {
      constructor(o) {
        this.options = { ...o }; this.cols = 80; this.rows = 24; this.written = ""; this.on = {};
        this.parser = { registerOscHandler: (n, f) => this.on[n] = f }; this.unicode = {}; this.buffer = { active: { cursorX: 0, cursorY: 0 } };
      }
      loadAddon() {} open() {} focus() {} dispose() {} attachCustomKeyEventHandler() {} hasSelection() { return false; }
      blur() { this.blurred = true; }
      onTitleChange(f) { this.on.title = f; } onBinary(f) { this.on.binary = f; } onSelectionChange(f) { this.on.selection = f; }
      onData(f) { this.on.data = f; } onResize(f) { this.on.resize = f; }
      // like the real one: later, and only then the callback. "stuck": a terminal that cannot keep up
      write(d, done) {
        this.written += typeof d === "string" ? d : new TextDecoder().decode(d);
        if (done) (this.stuck ??= null) ? this.stuck.push(done) : setTimeout(done);
      }
      paste(d) { this.pasted = d; }
      resizeTo(cols, rows) { this.cols = cols; this.rows = rows; this.on.resize({ cols, rows }); }
    }`,
  "@xterm/addon-fit": `export class FitAddon { fit() {} }`,
  "@xterm/addon-search": `export class SearchAddon {}`,
  "@xterm/addon-webgl": `export class WebglAddon { onContextLoss() {} dispose() {} }`,
  "@xterm/addon-unicode11": `export class Unicode11Addon {}`,
};

const server = await createServer({
  configFile: false,
  root: fileURLToPath(new URL("..", import.meta.url)),
  logLevel: "error",
  appType: "custom",
  server: { middlewareMode: true, watch: null, ws: false, hmr: false },
  optimizeDeps: { noDiscovery: true, include: [] },
  ssr: { noExternal: [/^@tauri-apps\//, /^@xterm\//] },
  plugins: [
    {
      name: "tac-test-stubs",
      enforce: "pre",
      resolveId: (id) => (id in stubs ? "\0stub:" + id : undefined),
      load: (id) => (id.startsWith("\0stub:") ? stubs[id.slice(6)] : undefined),
    },
  ],
});

export const load = (file) => server.ssrLoadModule("/src/" + file);
/** After a test that failed, something may still be on the page and wait for its timer (the cat does). That would keep the run from ending */
export const stop = () => {
  window.close();
  return server.close();
};

export const tick = (ms = 0) => new Promise((r) => setTimeout(r, ms));
/** a promise that the test settles itself */
export function deferred() {
  const d = {};
  d.promise = new Promise((res, rej) => Object.assign(d, { resolve: res, reject: rej }));
  return d;
}

const { createRoot } = await import("react-dom/client");
const { act, createElement } = await import("react");
export { act, createElement };

/** Renders a component into the page; returns its container and an unmount function. */
export async function render(el) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  await act(async () => root.render(el));
  return { host, root, unmount: () => act(async () => { root.unmount(); host.remove(); }) };
}

/** Types into an input the way React notices. */
export async function type(input, text) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, text);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
}
export const click = (el, name = "click", init = {}) =>
  act(async () => el.dispatchEvent(new window.MouseEvent(name, { bubbles: true, cancelable: true, ...init })));
/** One drag event; `data` plays the part of the browser's dataTransfer and is shared by the events of one drag. */
export const drag = async (el, name, data) => {
  const e = new window.Event(name, { bubbles: true, cancelable: true });
  e.dataTransfer = data;
  await act(async () => el.dispatchEvent(e));
  return e;
};
export const dragData = (items = {}) => ({
  items,
  get types() { return Object.keys(items); },
  setData: (k, v) => void (items[k] = v),
  getData: (k) => items[k] ?? "",
});
export const press = (key) => act(async () => document.body.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })));
