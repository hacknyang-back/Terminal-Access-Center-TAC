import { invoke, Channel } from "@tauri-apps/api/core";

export interface CmdError {
  code: string;
  message: string;
}

// ---------------------------------------------------------------- privacy: never show the user's home path
// The Windows home folder carries the account name (C:\Users\<name>). Everything the UI displays goes through
// tildify() so it reads "~\Downloads"; inputs go through untildify() before they reach the backend.
let HOME = "";
const reEsc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
let homeRe: RegExp | null = null;
export function setHome(h: string) {
  HOME = (h || "").replace(/[\\/]+$/, "");
  if (!HOME) {
    homeRe = null;
    return;
  }
  // match both separators, case-insensitive (Windows), only at a path boundary
  const pat = HOME.split(/[\\/]/).map(reEsc).join("[\\\\/]");
  homeRe = new RegExp(pat + "(?=$|[\\\\/\\s'\":])", "gi");
}
export function tildify(s: string): string {
  if (!homeRe || !s) return s;
  return s.replace(homeRe, "~");
}
export function untildify(s: string): string {
  if (!HOME) return s;
  if (s === "~") return HOME;
  if (/^~[\\/]/.test(s)) return HOME + s.slice(1);
  return s;
}

/**
 * Text from outside (file names, server messages) as it can be shown safely: control and invisible characters, and characters that turn
 * the direction of the text around them ("exe.pdf" for "fdp.exe"), are made visible. The core has the same list
 * (`misleading` in sftp.rs), and says why U+200C and U+200D are not in it. `lines` keeps line breaks and tabs, for whole messages.
 */
export function plain(s: string, lines = false): string {
  // eslint-disable-next-line no-control-regex
  return s.replace(/[\x00-\x1f\x7f-\x9f\xad\u061c\u115f\u1160\u180e\u200b\u200e\u200f\u2028-\u202e\u2060-\u2069\u3164\ufeff\uffa0]/g, (c) => (lines && (c === "\n" || c === "\t") ? c : "\ufffd"));
}

export function errMsg(e: unknown): string {
  const m = e && typeof e === "object" && "message" in e ? (e as CmdError).message : e;
  return plain(tildify(String(m)), true);
}
export function errCode(e: unknown): string {
  if (e && typeof e === "object" && "code" in e) return String((e as CmdError).code);
  return "ERROR";
}

/** How a server writes text: "" is UTF-8. */
export type Encoding = "" | "euc-kr";

export interface SessionInfo {
  id: string;
  name: string;
  host: string;
  port: number;
  username: string;
  auth: "password" | "key";
  keyPath?: string | null;
  group: string;
  description: string;
  encoding?: Encoding;
  hasPassword: boolean;
  hasPassphrase: boolean;
}

export interface SessionInput {
  id?: string;
  name: string;
  host: string;
  port: number;
  username: string;
  auth: "password" | "key";
  keyPath?: string | null;
  group: string;
  description: string;
  encoding: Encoding;
  password?: string | null;
  passphrase?: string | null;
}

/** What a terminal or SFTP view connects to. Contains no secrets. */
export interface Target {
  sessionId?: string;
  host: string;
  port: number;
  username: string;
  auth: "password" | "key" | "auto";
  keyPath?: string | null;
  /** chosen for this tab, in place of what the session says */
  encoding?: Encoding;
  /** what the session said, in case it is deleted while the tab is open */
  sessionEncoding?: Encoding;
  label: string;
}

export interface ConnectRequest {
  sessionId?: string;
  host: string;
  port: number;
  username: string;
  auth: string;
  keyPath?: string | null;
  encoding?: Encoding;
  sessionEncoding?: Encoding;
  password?: string;
  passphrase?: string;
  savePassword?: boolean;
  allowNetworkKey?: boolean;
}

export type PaneEvent =
  | {
      type: "hostKey";
      requestId: string;
      status: "new" | "changed";
      host: string;
      port: number;
      algorithm: string;
      fingerprint: string;
      oldFingerprint?: string | null;
    }
  | { type: "question"; requestId: string; topic: string; path: string }
  /** nobody waits for the answer any more */
  | { type: "questionOver"; requestId: string }
  | { type: "banner"; message: string }
  | { type: "closed"; reason: string; exitStatus?: number | null };

export interface AppInfo {
  version: string;
  portable: boolean;
  secretsSupported: boolean;
  platform: string;
  home: string;
}

export interface Entry {
  name: string;
  /** the name a download gets on this PC, if it differs (characters Windows does not allow) */
  localName?: string | null;
  path: string;
  isDir: boolean;
  isLink: boolean;
  size: number;
  mtime?: number | null;
  perm?: string | null;
  hidden: boolean;
}

/** `overwrite` only for what the user was asked about: a file that turns up in the meantime is left alone */
export interface TransferItem {
  src: string;
  destDir: string;
  overwrite: boolean;
}

export type TransferEvent =
  | { type: "progress"; file: string; bytes: number; total: number; fileBytes: number; fileTotal: number; speed: number }
  | { type: "fileDone"; file: string }
  | { type: "skipped"; file: string; reason: string }
  | { type: "failed"; file: string; error: string }
  | { type: "note"; file: string; text: string }
  | { type: "finished"; ok: boolean; cancelled: boolean; error?: string | null; bytes: number; seconds: number };

export interface ImportItem {
  name: string;
  host: string;
  port: number;
  username: string;
  auth: "password" | "key";
  keyPath?: string | null;
  group: string;
  encoding: Encoding;
  source: string;
  notes: string[];
}

export function toRequest(t: Target): ConnectRequest {
  return { sessionId: t.sessionId, host: t.host, port: t.port, username: t.username, auth: t.auth, keyPath: t.keyPath, encoding: t.encoding, sessionEncoding: t.sessionEncoding };
}

/** How the server's text is read in this tab, or will be once it is connected. */
export function encodingOf(t: Target): Encoding {
  return t.encoding ?? t.sessionEncoding ?? "";
}
/** `t`, connected: `used` is what the core says ("utf-8" or "euc-kr"). */
export function connectedWith(t: Target, used?: string): Target {
  return t.encoding === undefined ? { ...t, sessionEncoding: used === "euc-kr" ? "euc-kr" : "" } : t;
}

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  openDataDir: () => invoke<void>("open_data_dir"),
  settingsGet: (key: string) => invoke<string | null>("settings_get", { key }),
  settingsSet: (key: string, value: string) => invoke<void>("settings_set", { key, value }),
  /** the same command that the window API of Tauri sends; the window is called "main" */
  setFullscreen: (value: boolean) => invoke<void>("plugin:window|set_fullscreen", { label: "main", value }),

  sessionsList: () => invoke<{ sessions: SessionInfo[]; groups: string[] }>("sessions_list"),
  sessionSave: (input: SessionInput) => invoke<{ id: string; warning?: string | null }>("session_save", { input }),
  sessionDelete: (id: string) => invoke<void>("session_delete", { id }),
  sessionDuplicate: (id: string) => invoke<string>("session_duplicate", { id }),
  sessionMove: (id: string, group: string) => invoke<void>("session_move", { id, group }),
  sessionForgetPassword: (id: string) => invoke<void>("session_forget_password", { id }),
  sessionForgetPassphrase: (id: string) => invoke<void>("session_forget_passphrase", { id }),
  groupCreate: (name: string) => invoke<void>("group_create", { name }),
  groupRename: (old: string, next: string) => invoke<void>("group_rename", { old, new: next }),
  groupDelete: (name: string) => invoke<void>("group_delete", { name }),
  knownHosts: () =>
    invoke<{ host: string; port: number; algorithm: string; fingerprint: string }[]>("known_hosts_list"),
  knownHostForget: (host: string, port: number) => invoke<void>("known_host_forget", { host, port }),

  sshOpen: (
    paneId: string,
    attempt: number,
    req: ConnectRequest,
    cols: number,
    rows: number,
    onData: Channel<ArrayBuffer>,
    onEvent: Channel<PaneEvent>,
  ) =>
    invoke<{ host: string; port: number; username: string; encoding?: "utf-8" | "euc-kr"; warning?: string | null }>("ssh_open", {
      paneId,
      attempt,
      req,
      cols,
      rows,
      onData,
      onEvent,
    }),
  sshWrite: (paneId: string, data: string) => invoke<void>("ssh_write", { paneId, data }),
  /** `bytes` of the output of connection `attempt` are on the screen: the core only sends on if there is room */
  sshDrawn: (paneId: string, attempt: number, bytes: number) => invoke<void>("ssh_drawn", { paneId, attempt, bytes }),
  sshSetEncoding: (paneId: string, encoding: Encoding) => invoke<void>("ssh_set_encoding", { paneId, encoding }),
  /** the text as a server with this encoding gets it ("_" for what it does not have), and the characters it does not have */
  pastePreview: (text: string, encoding: Encoding) => invoke<[string, string[]]>("paste_preview", { text, encoding }),
  sshResize: (paneId: string, cols: number, rows: number) => invoke<void>("ssh_resize", { paneId, cols, rows }),
  sshClose: (paneId: string) => invoke<void>("ssh_close", { paneId }),
  /** "" for "none of it" */
  questionAnswer: (requestId: string, answer: string) => invoke<void>("question_answer", { requestId, answer }),
  hostkeyAnswer: (requestId: string, accept: boolean) => invoke<void>("hostkey_answer", { requestId, accept }),

  sftpOpen: (sftpId: string, req: ConnectRequest, startPath: string | null, onEvent: Channel<PaneEvent>) =>
    invoke<{ home: string; start: string; host: string; username: string; encoding: string; warning?: string | null }>("sftp_open", {
      sftpId,
      req,
      startPath,
      onEvent,
    }),
  sftpClose: (sftpId: string) => invoke<void>("sftp_close", { sftpId }),
  sftpList: (sftpId: string, path: string) => invoke<Entry[]>("sftp_list", { sftpId, path }),
  sftpMkdir: (sftpId: string, path: string) => invoke<void>("sftp_mkdir", { sftpId, path }),
  sftpRename: (sftpId: string, from: string, to: string) => invoke<void>("sftp_rename", { sftpId, from, to }),
  sftpRemove: (sftpId: string, paths: string[]) => invoke<void>("sftp_remove", { sftpId, paths }),
  sftpTransfer: (
    sftpId: string,
    transferId: string,
    direction: "upload" | "download",
    items: TransferItem[],
    onEvent: Channel<TransferEvent>,
  ) => invoke<void>("sftp_transfer", { sftpId, transferId, direction, items, onEvent }),
  sftpCancel: (transferId: string) => invoke<void>("sftp_cancel", { transferId }),
  localList: (path: string) => invoke<Entry[]>("local_list", { path }),
  localRoots: () => invoke<string[]>("local_roots"),
  localMkdir: (path: string) => invoke<void>("local_mkdir", { path }),
  localRename: (from: string, to: string) => invoke<void>("local_rename", { from, to }),
  localRemove: (paths: string[]) => invoke<void>("local_remove", { paths }),

  importDefaults: () => invoke<{ xshell: string[]; sshConfig?: string | null }>("import_defaults"),
  importScan: (kind: "xshell" | "putty" | "openssh", path: string) =>
    invoke<{ items: ImportItem[]; warnings: string[]; source: string }>("import_scan", { kind, path }),
  importApply: (items: ImportItem[], skipDuplicates: boolean) =>
    invoke<{ added: number; skipped: number; failed: string[] }>("import_apply", { items, skipDuplicates }),
};

export { Channel };

let seq = 0;
export function uid(prefix: string): string {
  seq += 1;
  return `${prefix}-${Date.now().toString(36)}-${seq}-${Math.random().toString(36).slice(2, 7)}`;
}

/** "user:password@host": the address is shown on the tab and kept for the next start, so no password may be in it. */
export function hasPassword(s: string): boolean {
  const at = s.lastIndexOf("@");
  return at >= 0 && s.slice(0, at).includes(":");
}

/** What 1.2.1 may have kept of such an address in the tabs of the last run. */
export function withoutPassword(s: string): string {
  return hasPassword(s) ? s.slice(0, s.indexOf(":")) + s.slice(s.lastIndexOf("@")) : s;
}

/** Parse "user@host:port" / "host" / "user@host" / "ssh user@host -p 2222". */
export function parseQuick(s: string): { host: string; port: number; username: string } | null {
  let t = s.trim();
  if (!t) return null;
  let port = 22;
  const pm = t.match(/\s-p\s*(\d+)/);
  if (pm) {
    port = Number(pm[1]);
    t = t.replace(pm[0], "");
  }
  t = t.replace(/^ssh\s+/, "").trim();
  let username = "";
  const at = t.lastIndexOf("@");
  if (hasPassword(t)) return null;
  if (at >= 0) {
    username = t.slice(0, at);
    t = t.slice(at + 1);
  }
  const v6 = t.match(/^\[(.+)\](?::(\d+))?$/);
  if (v6) {
    t = v6[1];
    if (v6[2]) port = Number(v6[2]);
  } else {
    const c = t.split(":");
    if (c.length === 2 && /^\d+$/.test(c[1])) {
      t = c[0];
      port = Number(c[1]);
    }
  }
  if (!t || /\s/.test(t) || !(port > 0 && port < 65536)) return null;
  return { host: t, port, username };
}

export function sessionTarget(s: SessionInfo): Target {
  return {
    sessionId: s.id,
    host: s.host,
    port: s.port,
    username: s.username,
    auth: s.auth,
    keyPath: s.keyPath,
    sessionEncoding: s.encoding ?? "",
    label: s.name || `${s.username}@${s.host}`,
  };
}

export function fmtSize(n: number): string {
  if (n < 1023.5) return `${Math.round(n)} B`; // a speed is seldom a whole number
  const u = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${u[i]}`;
}

export function fmtTime(sec?: number | null): string {
  if (!sec) return "";
  const d = new Date(sec * 1000);
  const p = (x: number) => String(x).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}
