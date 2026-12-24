import type { TransferEvent, TransferItem } from "./api";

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
  /** which files were skipped, and why (shown as a tooltip) */
  notes: string[];
  /** what the user has to know: files that failed, or that were left on the server. Always shown, and never crowded out by skipped files */
  toKnow: string[];
}

const add = (list: string[], most: number, file: string, why: string) =>
  list.length < most ? [...list, `${file}: ${why}`] : list.length === most ? [...list, "… (더 있습니다)"] : list;

export function applyTransferEvent(t: Transfer, ev: TransferEvent): Transfer {
  switch (ev.type) {
    case "progress":
      return { ...t, bytes: ev.bytes, total: ev.total, speed: ev.speed, file: ev.file };
    case "skipped":
      return { ...t, skipped: t.skipped + 1, notes: add(t.notes, 20, ev.file, ev.reason) };
    case "failed":
      return { ...t, toKnow: add(t.toKnow, 200, ev.file, ev.error) };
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
export function setRunning(tabId: string, n: number) {
  if (n > 0) running.set(tabId, n);
  else running.delete(tabId);
}
export function runningIn(tabId: string): number {
  return running.get(tabId) ?? 0;
}
