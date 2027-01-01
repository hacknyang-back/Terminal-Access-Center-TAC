// Terminal pane controller: owns one xterm.js instance + one SSH connection.
// Lives outside React so splitting / re-layout never destroys a running session.
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { WebglAddon } from "@xterm/addon-webgl";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { api, Channel, connectedWith, encodingOf, errCode, errMsg, plain, toRequest, type Encoding, type PaneEvent, type Target } from "./api";
import { InputQueue } from "./inputQueue";
import { getSettings, onSettings, terminalThemes, updateSettings, type Settings } from "./settings";
import { ui, toast } from "./ui";

export type PaneStatus = "idle" | "connecting" | "connected" | "disconnected";

export interface PaneHooks {
  /** app-level shortcuts, handled before the terminal sees the key */
  onShortcut: (e: KeyboardEvent, pane: PaneController) => boolean;
  onContextMenu: (x: number, y: number, pane: PaneController) => void;
  onFocus: (pane: PaneController) => void;
  onChange: () => void;
  /** a connection attempt succeeded (used for "recent" ordering and to wake restored sibling panes) */
  onConnected: (pane: PaneController) => void;
  onRename: (pane: PaneController) => void;
}

/** The core hears what was drawn in steps of this size (it goes on below 512 KB, `GO_ON` in ssh.rs). */
const ACK_STEP = 128 * 1024;
/**
 * A window that is not visible may draw very little: browsers slow its timers down. A long build in a minimized window
 * must not wait for that, so output is taken on arrival there, up to this much (xterm.js throws data away at 50 MB).
 */
const HIDDEN_BACKLOG = 32 * 1024 * 1024;
/** What a message costs besides its content; the core counts the same (`MESSAGE` in ssh.rs). */
const MESSAGE = 1024;

const DIM = "\x1b[90m";
const RED = "\x1b[31m";
const RST = "\x1b[0m";

/** Taking a mark out can put another one together from the rest, so the end is looked at after every character. */
export function withoutPasteMarks(text: string): string {
  if (!text.includes("~")) return text;
  const out: string[] = [];
  for (const c of text) {
    out.push(c);
    if (c !== "~") continue;
    const tail = out.slice(-6).join("");
    const mark = tail.match(/(?:\x1b\[|\x9b)20[01]~$/); // eslint-disable-line no-control-regex
    if (mark) out.length -= mark[0].length;
  }
  return out.join("");
}

/**
 * Korean from macOS comes with its syllables taken apart (NFD): they are put together again. But no character is exchanged
 * for another one, as NFC does it: EUC-KR has many Hanja twice, once for each way to read them, and to a server these are
 * different. And a Greek question mark would become ";", which ends a command.
 */
export function composed(s: string): string {
  let out = "";
  let run = "";
  let marks = 0; // sorting an endless row of accents would freeze the window; real text has one or two
  for (const c of s) {
    marks = c >= "\u0300" && /\p{M}/u.test(c) ? marks + 1 : 0;
    if (marks <= 30 && (c < "\x80" || c.normalize("NFC") === c)) {
      run += c;
    } else {
      out += run.normalize("NFC") + c;
      run = "";
    }
  }
  return out + run.normalize("NFC");
}

// Keep immediate tab switches cheap without allocating a GPU context for
// every restored session. Visible split panes never count against this limit.
const warmRenderers = new Set<PaneController>();
const maxHiddenRenderers = 4;

export class PaneController {
  readonly id: string;
  target: Target;
  status: PaneStatus = "idle";
  statusText = "";
  cwd: string | null = null;
  /** how the server writes its text, as the core uses it for this connection */
  encoding: Encoding = "";
  /** restored from the last workspace and still waiting for its first connect */
  pendingRestore = false;
  /** name the user gave this pane (split panes can be renamed like tabs) */
  customLabel: string | undefined = undefined;
  readonly term: Terminal;
  readonly el: HTMLDivElement;
  private fit = new FitAddon();
  readonly search = new SearchAddon();
  private webgl: WebglAddon | null = null;
  private rendererFailed = false;
  private rendererTimer: number | undefined;
  private hooks: PaneHooks;
  private disposed = false;
  private selected = false;
  private pasteEpoch = 0;
  private resizeTimer: number | undefined;
  private ro: ResizeObserver;
  private unsubSettings: () => void;
  private connectSeq = 0;
  private lastSize = { cols: 0, rows: 0 };
  private input = new InputQueue((d) => api.sshWrite(this.id, d));
  /** output that xterm.js still has to draw, also from an earlier connection */
  private undrawn = 0;

  constructor(id: string, target: Target, hooks: PaneHooks) {
    this.id = id;
    this.target = target;
    this.encoding = encodingOf(target);
    this.hooks = hooks;
    const s = getSettings();
    this.term = new Terminal({
      allowProposedApi: true,
      fontFamily: s.fontFamily,
      fontSize: s.fontSize,
      lineHeight: s.lineHeight,
      scrollback: s.scrollback,
      cursorBlink: s.cursorBlink,
      theme: terminalThemes[s.theme],
      macOptionIsMeta: true,
      rightClickSelectsWord: false,
      // white: text in 256-colour / true-colour that would vanish on a light background is nudged until it reads
      minimumContrastRatio: s.theme === "white" ? 4.5 : 1,
      // OSC 8: the server chooses both the text and the address of such a link. TAC does not open any.
      linkHandler: { activate() {} },
      // OSC 52 is not enabled (no clipboard addon): remote output can never change the clipboard.
    });
    this.term.loadAddon(this.fit);
    this.term.loadAddon(this.search);
    const u = new Unicode11Addon();
    this.term.loadAddon(u);
    this.term.unicode.activeVersion = "11";

    this.el = document.createElement("div");
    this.el.className = "xterm-host";
    this.term.open(this.el);

    // OSC 7: current directory reported by the remote shell (file://host/path)
    this.term.parser.registerOscHandler(7, (data) => {
      try {
        const u = new URL(data);
        if (u.protocol === "file:") this.setCwd(decodeURIComponent(u.pathname));
      } catch {
        /* ignore malformed */
      }
      return true;
    });
    // Fallback: default Ubuntu/Debian PS1 sets the title to "user@host: /path"
    this.term.onTitleChange((t) => {
      const m = t.match(/^[^@\s]+@[^:\s]+:\s?(~.*|\/.*)$/);
      if (m) this.setCwd(m[1]);
    });

    this.term.onData((d) => this.onInput(d));
    // Mouse reports of old programs. Beyond column 95 they are bytes that no text encoding would pass on as they are: a
    // click that goes missing is better than one in another place.
    this.term.onBinary((d) => {
      if ([...d].every((c) => c < "\x80")) this.onInput(d);
    });
    this.term.onResize(({ cols, rows }) => this.sendResize(cols, rows));
    this.term.onSelectionChange(() => {
      if (getSettings().copyOnSelect && this.term.hasSelection()) {
        const sel = this.term.getSelection();
        if (sel) writeText(sel).catch(() => {});
      }
    });
    this.term.attachCustomKeyEventHandler((e) => this.keyHandler(e));
    this.term.textarea?.addEventListener("focus", () => this.hooks.onFocus(this));

    // The browser's own paste (a clipboard manager, a key TAC does not know) would go to xterm.js without the questions
    // that TAC asks.
    this.el.addEventListener(
      "paste",
      (e) => {
        e.preventDefault();
        e.stopPropagation();
        this.paste(e.clipboardData?.getData("text/plain") ?? "");
      },
      true,
    );
    this.el.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      if (getSettings().rightClickPaste && !e.ctrlKey && !e.shiftKey) {
        this.pasteFromClipboard();
      } else {
        this.hooks.onContextMenu(e.clientX, e.clientY, this);
      }
    });
    // Ctrl + mouse wheel: font size
    this.el.addEventListener(
      "wheel",
      (e) => {
        if (!e.ctrlKey) return;
        e.preventDefault();
        this.zoom(e.deltaY < 0 ? 1 : -1);
      },
      { passive: false },
    );

    this.ro = new ResizeObserver(() => this.refit());
    this.ro.observe(this.el);
    let previous = s;
    this.unsubSettings = onSettings((next) => {
      this.applySettings(next, previous);
      previous = next;
    });
  }

  get label() {
    return this.customLabel ?? this.target.label;
  }

  private setCwd(path: string) {
    if (this.disposed || this.cwd === path) return;
    this.cwd = path;
    this.hooks.onChange();
  }

  /** same menu as a right-click inside the terminal */
  openMenu(x: number, y: number) {
    this.hooks.onContextMenu(x, y, this);
  }

  requestRename() {
    this.hooks.onRename(this);
  }

  attach(host: HTMLElement) {
    if (this.el.parentElement !== host) host.appendChild(this.el);
    // ResizeObserver fits the new host. connect() also measures before opening the PTY.
  }

  focus() {
    if (!this.disposed && document.activeElement !== this.term.textarea) this.term.focus();
  }

  // A modal can borrow focus without changing the selected pane. A tab/split
  // change invalidates a pending paste even when the user immediately returns.
  select(selected: boolean) {
    if (!selected) this.pasteEpoch++;
    this.selected = selected;
  }

  zoom(delta: number) {
    // changes the setting itself: anything else would be undone by the next settings change (sidebar, theme, ...)
    updateSettings({ fontSize: Math.min(40, Math.max(7, getSettings().fontSize + delta)) });
  }

  private visible() {
    return this.el.isConnected && this.el.clientWidth >= 20 && this.el.clientHeight >= 20;
  }

  private cancelRenderer() {
    window.clearTimeout(this.rendererTimer);
    this.rendererTimer = undefined;
  }

  refit() {
    if (this.disposed) return;
    if (!this.visible()) {
      this.cancelRenderer();
      if (this.webgl && !warmRenderers.has(this)) {
        warmRenderers.add(this);
        if (warmRenderers.size > maxHiddenRenderers) warmRenderers.values().next().value?.releaseRenderer();
      }
      return;
    }
    warmRenderers.delete(this);
    // xterm's DOM renderer is interactive immediately. Avoid building and tearing
    // down a GPU context for every tab crossed in a burst of switches.
    if (!this.webgl && !this.rendererFailed && getSettings().gpuRenderer && this.rendererTimer === undefined) {
      this.rendererTimer = window.setTimeout(() => {
        this.rendererTimer = undefined;
        if (this.disposed || !this.visible() || !getSettings().gpuRenderer) return;
        this.enableRenderer();
        this.refit(); // GPU cell metrics can differ from the DOM renderer's.
      }, 120);
    }
    try {
      this.fit.fit();
    } catch {
      /* hidden */
    }
  }

  private enableRenderer() {
    try {
      const w = new WebglAddon();
      w.onContextLoss(() => {
        if (this.webgl !== w || this.disposed) return;
        this.rendererFailed = true;
        this.releaseRenderer();
      });
      this.term.loadAddon(w);
      this.webgl = w;
    } catch {
      this.rendererFailed = true;
    }
  }

  private releaseRenderer() {
    this.cancelRenderer();
    warmRenderers.delete(this);
    const w = this.webgl;
    this.webgl = null;
    w?.dispose();
  }

  private applySettings(s: Settings, previous: Settings) {
    const o = this.term.options;
    if (s.theme !== previous.theme) {
      o.theme = terminalThemes[s.theme];
      o.minimumContrastRatio = s.theme === "white" ? 4.5 : 1;
    }
    if (s.cursorBlink !== previous.cursorBlink) o.cursorBlink = s.cursorBlink;
    if (s.scrollback !== previous.scrollback) o.scrollback = s.scrollback;
    if (s.gpuRenderer !== previous.gpuRenderer) {
      this.rendererFailed = false;
      if (!s.gpuRenderer) this.releaseRenderer();
    }
    // The observer handles container changes (including sidebar drags). Only
    // cell metrics, scrollbar visibility or a new renderer need an explicit fit.
    const fontChanged = s.fontFamily !== previous.fontFamily || s.fontSize !== previous.fontSize || s.lineHeight !== previous.lineHeight;
    if (fontChanged) {
      o.fontFamily = s.fontFamily;
      o.fontSize = s.fontSize;
      o.lineHeight = s.lineHeight;
    }
    const scrollbarChanged = (s.scrollback === 0) !== (previous.scrollback === 0);
    if (fontChanged || s.gpuRenderer !== previous.gpuRenderer || scrollbarChanged) this.refit();
  }

  private keyHandler(e: KeyboardEvent): boolean {
    if (!this.selected || this.disposed) return false;
    if (e.type !== "keydown") return true;
    // Ctrl+C is ALWAYS the remote interrupt. Copy is Ctrl+Shift+C / Ctrl+Insert.
    if (e.ctrlKey && e.shiftKey && e.code === "KeyC") {
      const sel = this.term.getSelection();
      if (sel) writeText(sel).catch(() => {});
      e.preventDefault();
      return false;
    }
    if (e.ctrlKey && !e.shiftKey && e.code === "Insert") {
      const sel = this.term.getSelection();
      if (sel) writeText(sel).catch(() => {});
      return false;
    }
    if ((e.ctrlKey && e.shiftKey && e.code === "KeyV") || (e.shiftKey && !e.ctrlKey && e.code === "Insert")) {
      e.preventDefault();
      this.pasteFromClipboard();
      return false;
    }
    if (this.hooks.onShortcut(e, this)) {
      e.preventDefault();
      return false;
    }
    return true;
  }

  async pasteFromClipboard() {
    if (this.disposed || !this.selected) return;
    const epoch = this.pasteEpoch;
    let text = "";
    try {
      text = (await readText()) ?? "";
    } catch {
      return;
    }
    if (epoch === this.pasteEpoch) await this.paste(text);
  }

  async paste(copied: string) {
    if (!copied || this.disposed || !this.selected) return;
    const epoch = this.pasteEpoch;
    // control characters other than TAB / CR / LF are suspicious; so is text that reads differently from what it is
    const visible = copied.replace(/\r/g, "");
    const dangerous = plain(visible, true) !== visible;
    // The shell takes a paste as text, not as typed keys, until it sees this mark: text must not bring its own.
    const clean = withoutPasteMarks(copied);
    for (;;) {
      const encoding = this.encoding;
      let text = clean;
      let missing: string[] = [];
      if (encoding === "euc-kr") [text, missing] = await api.pastePreview(composed(text), encoding);
      if (epoch !== this.pasteEpoch) return;
      let end = text.length;
      while (end > 0 && (text[end - 1] === "\n" || text[end - 1] === "\r")) end--;
      const line = text.slice(0, end);
      const multiline = /\r|\n/.test(line);
      const ask = getSettings().confirmMultilinePaste;
      // one copied line often ends with a line break, and that would run it right away: Enter stays with the user
      if (!multiline && ask) text = line;
      if (!text) return;
      if (dangerous || missing.length > 0 || (multiline && ask)) {
        const ok = await ui.confirmPaste(text, dangerous, missing);
        if (epoch !== this.pasteEpoch) return;
        if (!ok) return this.term.focus();
      }
      // connected meanwhile to a server that writes in another way: it would get something else than what was shown
      if (this.encoding !== encoding) continue;
      this.term.paste(text); // handles bracketed-paste mode and newline normalisation
      return this.term.focus();
    }
  }

  /** From now on, for this pane and what is opened from it. What is on the screen stays as it is. */
  setEncoding(encoding: Encoding) {
    this.target = { ...this.target, encoding };
    this.encoding = encoding;
    if (this.status === "connected") api.sshSetEncoding(this.id, encoding).catch((e) => toast(errMsg(e), "error"));
    this.hooks.onChange();
    this.focus();
  }

  copySelection() {
    const sel = this.term.getSelection();
    if (sel) writeText(sel).catch(() => {});
  }

  private onInput(d: string) {
    // xterm can deliver an IME commit asynchronously after a focus change.
    // Keep terminal protocol replies (cursor reports, focus out, etc.) working.
    if (this.disposed || (!this.selected && !d.startsWith("\x1b"))) return;
    if (this.status === "connected") {
      this.input.push(this.encoding === "euc-kr" ? composed(d) : d);
    } else if (this.status === "disconnected" && (d === "\r" || d === "\n")) {
      this.connect();
    }
  }

  private sendResize(cols: number, rows: number) {
    if (this.disposed) return;
    if (cols === this.lastSize.cols && rows === this.lastSize.rows) return;
    this.lastSize = { cols, rows };
    this.hooks.onChange(); // the status bar shows the size
    window.clearTimeout(this.resizeTimer);
    if (this.status !== "connected") return; // connect compares the final size with the initial PTY
    this.resizeTimer = window.setTimeout(() => {
      if (this.status === "connected") api.sshResize(this.id, cols, rows).catch(() => {});
    }, 60);
  }

  private setStatus(s: PaneStatus, text = "") {
    this.status = s;
    this.statusText = text;
    this.hooks.onChange();
  }

  private line(msg: string, color = DIM) {
    this.term.write(`\r\n${color}${msg}${RST}\r\n`);
  }

  /** Connect (or reconnect). Prompts for missing credentials. */
  async connect(secrets?: { password?: string; passphrase?: string; savePassword?: boolean; username?: string; allowNetworkKey?: boolean }): Promise<void> {
    if (this.disposed || this.status === "connecting") return;
    this.pendingRestore = false;
    const seq = ++this.connectSeq;
    if (this.status === "connected") this.pasteEpoch++;
    this.input.clear();
    this.input = new InputQueue((d) => api.sshWrite(this.id, d)); // a write stuck in the old connection must not hold up this one
    this.setStatus("connecting", "연결 중");
    const t = this.target;
    if (!secrets) {
      // first attempt only: retries after a password prompt stay on the same line
      if (this.term.buffer.active.cursorY > 0 || this.term.buffer.active.cursorX > 0) this.term.write("\r\n");
      this.term.write(`${DIM}${t.username ? t.username + "@" : ""}${t.host}:${t.port} 에 연결하는 중...${RST}\r\n`);
    }

    let untold = 0;
    const drawn = (bytes: number) => {
      untold += bytes;
      if (untold < ACK_STEP || seq !== this.connectSeq) return;
      api.sshDrawn(this.id, seq, untold).catch(() => {});
      untold = 0;
    };
    const onData = new Channel<ArrayBuffer>();
    onData.onmessage = (buf) => {
      if (seq !== this.connectSeq) return;
      const size = buf.byteLength + MESSAGE;
      const early = document.hidden && this.undrawn < HIDDEN_BACKLOG;
      this.undrawn += size;
      const done = () => {
        this.undrawn -= size;
        if (!early) drawn(size);
      };
      try {
        this.term.write(new Uint8Array(buf), done);
      } catch {
        done(); // it has too much already and throws this away; the core must not wait for it
      }
      if (early) drawn(size);
    };
    let closed = false; // the shell can end before the "opened" answer arrives (nologin, forced command)
    const onEvent = new Channel<PaneEvent>();
    onEvent.onmessage = async (ev) => {
      if (seq !== this.connectSeq) return;
      if (ev.type === "hostKey") {
        const ok = await ui.askHostKey(ev);
        await api.hostkeyAnswer(ev.requestId, ok);
      } else if (ev.type === "banner") {
        this.term.write(ev.message.replace(/\r?\n/g, "\r\n"));
      } else if (ev.type === "closed") {
        closed = true;
        this.pasteEpoch++;
        this.input.clear();
        this.line(`${ev.reason}. Enter 키를 누르면 다시 연결합니다.`, "\x1b[33m");
        this.setStatus("disconnected", ev.reason);
      }
    };

    const req = { ...toRequest(t), ...secrets };
    if (secrets?.username) req.username = secrets.username;
    try {
      this.refit();
      const { cols, rows } = this.term;
      const r = await api.sshOpen(this.id, seq, req, cols, rows, onData, onEvent);
      if (seq !== this.connectSeq) return;
      if (secrets?.username) {
        // duplicate, split, reconnect and SFTP use the typed name too
        this.target = { ...t, username: secrets.username, label: t.sessionId ? t.label : `${secrets.username}@${t.host}` };
      }
      this.target = connectedWith(this.target, r.encoding);
      if (r.warning) toast(r.warning, "error");
      if (closed) return;
      this.lastSize = { cols, rows };
      this.encoding = encodingOf(this.target);
      this.setStatus("connected", `${r.username}@${r.host}:${r.port}`);
      this.sendResize(this.term.cols, this.term.rows); // the window may have changed while connecting
      this.hooks.onConnected(this);
      // dialogs (host key / password) took the focus: give it back so the user can type right away
      // (but never steal it from another pane the user is already typing in)
      const ae = document.activeElement;
      const free = !ae || ae === document.body || this.el.contains(ae);
      if (this.selected && free && this.el.offsetParent !== null && !document.querySelector(".modal-back")) this.focus();
    } catch (e) {
      if (seq !== this.connectSeq) return;
      const code = errCode(e);
      const msg = errMsg(e);
      this.status = "idle";
      if (code === "NEED_KEY_OK") {
        const ok = await ui.allowNetworkKey(msg);
        if (seq !== this.connectSeq) return;
        if (ok) return this.connect({ ...secrets, allowNetworkKey: true });
        this.line("다른 컴퓨터에 있는 키 파일이라 열지 않았습니다", RED);
        this.line("Enter 키를 누르면 다시 연결합니다.");
        return this.setStatus("disconnected", "연결 안 됨");
      } else if (code === "NEED_USERNAME") {
        const u = await ui.askText(`${t.host} 접속`, "사용자 이름 (login as)");
        if (seq !== this.connectSeq) return;
        if (u) return this.connect({ ...secrets, username: u.trim() });
      } else if (code === "NEED_PASSWORD" || (code === "AUTH_FAILED" && t.auth !== "key")) {
        const user = secrets?.username || t.username;
        const r = await ui.askSecret({
          title: "비밀번호 입력",
          detail: `${user}@${t.host}:${t.port}`,
          label: "비밀번호",
          error: code === "AUTH_FAILED" ? msg : undefined,
          allowSave: !!t.sessionId,
        });
        if (seq !== this.connectSeq) return;
        if (r) return this.connect({ ...secrets, password: r.value, savePassword: r.save });
      } else if (code === "NEED_PASSPHRASE") {
        const r = await ui.askSecret({
          title: "개인 키 암호",
          detail: msg,
          label: "키 암호 (passphrase)",
          error: secrets?.passphrase ? "암호가 올바르지 않습니다" : undefined,
          allowSave: false,
        });
        if (seq !== this.connectSeq) return;
        if (r) return this.connect({ ...secrets, passphrase: r.value });
      }
      this.line(msg, RED);
      this.line("Enter 키를 누르면 다시 연결합니다.");
      this.setStatus("disconnected", msg);
    }
  }

  /** Restored tab that needs a password: wait for the user instead of popping dialogs at startup. */
  idleHint() {
    if (this.disposed) return;
    const t = this.target;
    this.term.write(`${DIM}${t.username ? t.username + "@" : ""}${t.host}:${t.port} — Enter 키를 누르면 연결합니다.${RST}\r\n`);
    this.pendingRestore = true;
    this.setStatus("disconnected", "연결 안 됨");
  }

  async disconnect(reconnect = false) {
    const seq = ++this.connectSeq;
    this.pasteEpoch++;
    window.clearTimeout(this.resizeTimer);
    this.input.clear();
    this.setStatus("idle");
    await api.sshClose(this.id).catch(() => {});
    if (seq !== this.connectSeq) return;
    this.line("연결을 종료했습니다. Enter 키를 누르면 다시 연결합니다.");
    this.setStatus("disconnected", "연결 종료");
    if (reconnect) await this.connect();
  }

  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    this.cancelRenderer();
    warmRenderers.delete(this);
    this.select(false);
    this.connectSeq++;
    this.input.clear();
    window.clearTimeout(this.resizeTimer);
    api.sshClose(this.id).catch(() => {});
    this.ro.disconnect();
    this.unsubSettings();
    // WebGL 0.19 pauses its cursor timer on blur. Disposing while focused otherwise
    // keeps the textarea, controller and the entire scrollback alive via that timer.
    this.term.blur();
    this.term.dispose();
    this.el.remove();
  }
}

// ---------------------------------------------------------------- registry

const panes = new Map<string, PaneController>();
export function registerPane(p: PaneController) {
  panes.set(p.id, p);
}
export function getPane(id: string) {
  return panes.get(id);
}
export function removePane(id: string) {
  panes.get(id)?.dispose();
  panes.delete(id);
}
