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
  /** which files were skipped or failed, and why (shown as a tooltip) */
  notes: string[];
  /** there is something in the notes about files that were transferred */
  toKnow?: boolean;
}

const MAX_NOTES = 20;
const note = (t: Transfer, file: string, why: string) =>
  t.notes.length < MAX_NOTES ? [...t.notes, `${file}: ${why}`] : t.notes.length === MAX_NOTES ? [...t.notes, "…"] : t.notes;

export function applyTransferEvent(t: Transfer, ev: TransferEvent): Transfer {
  switch (ev.type) {
    case "progress":
      return { ...t, bytes: ev.bytes, total: ev.total, speed: ev.speed, file: ev.file };
    case "skipped":
      return { ...t, skipped: t.skipped + 1, notes: note(t, ev.file, ev.reason) };
    case "failed":
      return { ...t, notes: note(t, ev.file, ev.error) };
    case "note":
      return { ...t, toKnow: true, notes: note(t, ev.file, ev.text) };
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
