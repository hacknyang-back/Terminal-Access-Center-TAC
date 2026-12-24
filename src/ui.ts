// Small promise-based bus so non-React code (terminal controllers) can ask the user things.
import { plain, tildify, type PaneEvent } from "./api";

export type HostKeyEvent = Extract<PaneEvent, { type: "hostKey" }>;

/** `id` keeps the state of one question (typed text) apart from the next one waiting in line */
export type DialogReq = { id: number } & DialogBody;

type DialogBody =
  | {
      kind: "password";
      title: string;
      detail: string;
      label: string;
      error?: string;
      allowSave: boolean;
      resolve: (v: { value: string; save: boolean } | null) => void;
    }
  | { kind: "text"; title: string; label: string; initial: string; okText?: string; resolve: (v: string | null) => void }
  | { kind: "hostkey"; ev: HostKeyEvent; resolve: (v: boolean) => void }
  | {
      kind: "confirm";
      title: string;
      body: string;
      okText: string;
      danger?: boolean;
      extra?: { label: string; value: string }[];
      resolve: (v: string | null) => void;
    }
  | { kind: "paste"; text: string; dangerous: boolean; resolve: (v: boolean) => void };

type Listener = (stack: DialogReq[]) => void;
let stack: DialogReq[] = [];
let dialogSeq = 0;
const listeners = new Set<Listener>();

function push(d: DialogBody) {
  stack = [...stack, { ...d, id: ++dialogSeq }];
  listeners.forEach((l) => l(stack));
}
export function popDialog(d: DialogReq) {
  stack = stack.filter((x) => x !== d);
  listeners.forEach((l) => l(stack));
}
export function onDialogs(l: Listener) {
  listeners.add(l);
  return () => listeners.delete(l);
}

export const ui = {
  askSecret(o: { title: string; detail: string; label: string; error?: string; allowSave: boolean }) {
    return new Promise<{ value: string; save: boolean } | null>((resolve) => push({ kind: "password", ...o, resolve }));
  },
  askText(title: string, label: string, initial = "", okText?: string) {
    return new Promise<string | null>((resolve) => push({ kind: "text", title, label, initial, okText, resolve }));
  },
  askHostKey(ev: HostKeyEvent) {
    return new Promise<boolean>((resolve) => push({ kind: "hostkey", ev, resolve }));
  },
  /** returns the chosen value ("ok" or one of extra[].value) or null if cancelled */
  confirm(o: { title: string; body: string; okText?: string; danger?: boolean; extra?: { label: string; value: string }[] }) {
    return new Promise<string | null>((resolve) =>
      push({ kind: "confirm", title: o.title, body: o.body, okText: o.okText ?? "확인", danger: o.danger, extra: o.extra, resolve }),
    );
  },
  /** Opening a file on another computer makes Windows log in there. Asked once per file. */
  async allowNetworkKey(path: string) {
    const body = `이 세션의 키 파일은 다른 컴퓨터에 있습니다.\n\n${plain(path)}\n\n이 파일을 열면 Windows가 그 컴퓨터에 내 계정으로 로그인을 시도합니다. 직접 지정한 경로가 아니면 취소하고 세션 편집에서 지우세요.`;
    return (await ui.confirm({ title: "다른 컴퓨터의 키 파일", body, okText: "이 파일 사용", danger: true })) === "ok";
  },
  confirmPaste(text: string, dangerous: boolean) {
    return new Promise<boolean>((resolve) => push({ kind: "paste", text, dangerous, resolve }));
  },
};

// --- toasts (non-blocking notices)
export interface Toast {
  id: number;
  text: string;
  kind: "info" | "error" | "ok";
}
let toasts: Toast[] = [];
let toastSeq = 0;
const toastListeners = new Set<(t: Toast[]) => void>();
export function toast(text: string, kind: Toast["kind"] = "info") {
  const t = { id: ++toastSeq, text: plain(tildify(text), true), kind };
  toasts = [...toasts, t];
  toastListeners.forEach((l) => l(toasts));
  window.setTimeout(() => {
    toasts = toasts.filter((x) => x.id !== t.id);
    toastListeners.forEach((l) => l(toasts));
  }, kind === "error" ? 6000 : 3000);
}
export function onToasts(l: (t: Toast[]) => void) {
  toastListeners.add(l);
  return () => toastListeners.delete(l);
}
