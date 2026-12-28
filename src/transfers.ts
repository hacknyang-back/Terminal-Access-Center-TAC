import { plain, type TransferEvent, type TransferItem } from "./api";

export interface Transfer {
  id: string;
  direction: "upload" | "download";
  label: string;
  items: TransferItem[];
  bytes: number;
  total: number;
  speed: number;
  file: string;
  state: "running" | "done" | "failed" | "cancelled";
  error?: string;
  skipped: number;
  /** which files were skipped, and why (shown as a tooltip). If the user did not choose that, also in `toKnow` */
  notes: string[];
  /** files that failed. Always shown */
  failed: string[];
  /** what the user has to know or do, such as files that were left on the server. Always shown, before the failed ones */
  toKnow: string[];
}

/** One line for each: a name with a line break in it must not look like two. */
const add = (list: string[], most: number, file: string, why: string) =>
  list.length < most ? [...list, `${plain(file)}: ${plain(why.replace(/\s*[\r\n]\s*/g, " "))}`] : list.length === most ? [...list, "… (더 있습니다)"] : list;

export function applyTransferEvent(t: Transfer, ev: TransferEvent): Transfer {
  switch (ev.type) {
    case "progress":
      return { ...t, bytes: ev.bytes, total: ev.total, speed: ev.speed, file: ev.file };
    case "skipped":
      return {
        ...t,
        skipped: t.skipped + 1,
        notes: add(t.notes, 20, ev.file, ev.reason),
        toKnow: ev.reason === "이미 있음" ? t.toKnow : add(t.toKnow, 200, ev.file, `옮기지 않음: ${ev.reason}`),
      };
    case "failed":
      return { ...t, failed: add(t.failed, 200, ev.file, ev.error) };
    case "note":
      return { ...t, toKnow: add(t.toKnow, 200, ev.file, ev.text) };
    case "finished":
      return {
        ...t,
        state: ev.ok ? "done" : ev.cancelled ? "cancelled" : "failed",
        error: ev.error ?? undefined,
        bytes: ev.ok ? t.total : t.bytes,
        speed: ev.ok && ev.seconds > 0 ? ev.bytes / ev.seconds : t.speed,
      };
    default:
      return t;
  }
}

// Running transfers per SFTP tab, so closing the tab can ask first.
const running = new Map<string, number>();
const failed = new Map<string, number>();
const listeners = new Set<() => void>();
export function setRunning(tabId: string, n: number, bad = 0) {
  if (n > 0) running.set(tabId, n);
  else running.delete(tabId);
  if (bad > 0) failed.set(tabId, bad);
  else failed.delete(tabId);
  for (const l of listeners) l();
}
export function onTransfers(l: () => void) {
  listeners.add(l);
  return () => void listeners.delete(l);
}
/** The cat carries boxes and cheers. Next to a real transfer, or a failed one in the tab in front, that would look like an answer */
export const catHasToSit = (tabId: string | null) => running.size > 0 || (tabId !== null && failed.has(tabId));
export function runningIn(tabId: string): number {
  return running.get(tabId) ?? 0;
}
